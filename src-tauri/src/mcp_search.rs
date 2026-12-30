//! First-class local MCP stdio client for `mrkrsl/web-search-mcp`.
//!
//! The server is optional: when enabled and installed, Prism talks JSON-RPC 2.0
//! over the child process's stdio (and shares a single Playwright browser cache
//! under the app data directory). Any failure lets callers fall back to the
//! built-in Rust search.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::Manager;

const PINNED_TAG: &str = "v0.3.2";
const REPO_URL: &str = "https://github.com/mrkrsl/web-search-mcp.git";
const ZIP_URL: &str = "https://github.com/mrkrsl/web-search-mcp/releases/download/v0.3.2/web-search-mcp-v0.3.2.zip";
const BROWSER_HEADLESS: &str = "true";
const MAX_CONTENT_LENGTH: &str = "50000";

// ---------------------------------------------------------------------------
// Wire types (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchMcpStatus {
    pub enabled: bool,
    pub installed: bool,
    pub running: bool,
    pub node_available: bool,
    pub browser_path: Option<String>,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct WebSearchMcpInstallResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchMcpSetEnabledRequest {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchMcpEnabledResult {
    pub enabled: bool,
    pub running: bool,
}

// ---------------------------------------------------------------------------
// Paths + environment probes
// ---------------------------------------------------------------------------

fn mcp_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("STATUS_ERROR: {e}"))?;
    Ok(data.join("mcp"))
}

fn install_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(mcp_root(app)?.join("web-search-mcp"))
}

fn playwright_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(mcp_root(app)?.join("playwright"))
}

fn dist_index(dir: &Path) -> PathBuf {
    dir.join("dist").join("index.js")
}

pub(crate) fn installed_at(dir: &Path) -> bool {
    dist_index(dir).is_file() && dir.join("package.json").is_file()
}

fn node_available() -> bool {
    let output = Command::new("node").arg("--version").output();
    match output {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout);
            let version = version.trim().trim_start_matches('v');
            let major = version
                .split('.')
                .next()
                .and_then(|part| part.parse::<u64>().ok())
                .unwrap_or(0);
            major >= 18
        }
        _ => false,
    }
}

fn browser_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for key in [
        "PRISM_BROWSER_PATH",
        "CHROME_PATH",
        "CHROMIUM_PATH",
        "PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH",
    ] {
        if let Ok(path) = std::env::var(key) {
            let path = PathBuf::from(path);
            if path.is_file() {
                out.push(path);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for base in [
            std::env::var("PROGRAMFILES").unwrap_or_else(|_| r"C:\Program Files".into()),
            std::env::var("PROGRAMFILES(X86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into()),
            std::env::var("LOCALAPPDATA").unwrap_or_default(),
        ] {
            if base.is_empty() {
                continue;
            }
            out.push(
                PathBuf::from(&base)
                    .join("Google")
                    .join("Chrome")
                    .join("Application")
                    .join("chrome.exe"),
            );
            out.push(
                PathBuf::from(&base)
                    .join("Microsoft")
                    .join("Edge")
                    .join("Application")
                    .join("msedge.exe"),
            );
            out.push(
                PathBuf::from(&base)
                    .join("Chromium")
                    .join("Application")
                    .join("chrome.exe"),
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        for path in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            out.push(PathBuf::from(path));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for path in [
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
        ] {
            out.push(PathBuf::from(path));
        }
    }
    out
}

fn scan_playwright_chromium(root: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("chromium") {
            continue;
        }
        let base = entry.path();
        let relative_candidates = [
            "chrome-win/chrome.exe",
            "chrome-win64/chrome.exe",
            "chrome-linux/chrome",
            "chrome-linux64/chrome",
            "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
            "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ];
        for relative in relative_candidates {
            let candidate = base.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn detect_browser_path(app: &tauri::AppHandle) -> Option<String> {
    for candidate in browser_candidates() {
        if candidate.is_file() {
            return Some(crate::path_util::path_id(&candidate));
        }
    }
    if let Ok(dir) = playwright_dir(app) {
        if let Some(candidate) = scan_playwright_chromium(&dir) {
            return Some(crate::path_util::path_id(&candidate));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// JSON-RPC stdio client
// ---------------------------------------------------------------------------

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next_id: u64,
}

impl McpClient {
    fn start(app: &tauri::AppHandle) -> Result<Self, String> {
        let dir = install_dir(app).map_err(|e| format!("SERVER_START_FAILED: {e}"))?;
        if !installed_at(&dir) {
            return Err("SERVER_START_FAILED: mrkrsl/web-search-mcp is not installed".into());
        }
        if !node_available() {
            return Err("SERVER_START_FAILED: Node.js 18 or newer is required".into());
        }
        let browsers = playwright_dir(app).map_err(|e| format!("SERVER_START_FAILED: {e}"))?;
        let _ = std::fs::create_dir_all(&browsers);
        let mut command = Command::new("node");
        command
            .arg(dist_index(&dir))
            .current_dir(&dir)
            .env("PLAYWRIGHT_BROWSERS_PATH", &browsers)
            .env("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD", "1")
            .env("BROWSER_HEADLESS", BROWSER_HEADLESS)
            .env("BROWSER_TYPES", "chromium")
            .env("MAX_CONTENT_LENGTH", MAX_CONTENT_LENGTH)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("SERVER_START_FAILED: Could not launch node: {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or("SERVER_START_FAILED: MCP stdin unavailable")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("SERVER_START_FAILED: MCP stdout unavailable")?;
        let (tx, rx) = mpsc::channel::<Value>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    if tx.send(value).is_err() {
                        break;
                    }
                }
            }
        });
        let mut client = McpClient {
            child,
            stdin,
            rx,
            next_id: 0,
        };
        client.initialize()?;
        Ok(client)
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let line = json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string();
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("SERVER_START_FAILED: MCP write failed: {e}"))
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("MCP write failed: {e}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("MCP request timed out".into());
            }
            let value = self
                .rx
                .recv_timeout(remaining)
                .map_err(|_| "MCP request timed out".to_string())?;
            if value.get("id").and_then(|v| v.as_u64()) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("MCP request failed");
                return Err(message.to_string());
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn initialize(&mut self) -> Result<(), String> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "Prism", "version": "1.0.0"}
            }),
            Duration::from_secs(20),
        )?;
        let _ = result;
        self.notify("notifications/initialized", json!({}))
    }

    fn call_tool(&mut self, name: &str, arguments: Value, timeout: Duration) -> Result<String, String> {
        let result = self.request(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            timeout,
        )?;
        if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            let detail = tool_result_text(&result);
            return Err(if detail.is_empty() {
                format!("MCP tool {name} failed")
            } else {
                detail
            });
        }
        Ok(tool_result_text(&result))
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool_result_text(result: &Value) -> String {
    if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        let text = content
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(|v| v.as_str())
                    .or_else(|| item.get("content").and_then(|v| v.as_str()))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            return text;
        }
    }
    result
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

static CLIENT: OnceLock<Mutex<Option<McpClient>>> = OnceLock::new();

fn client_slot() -> &'static Mutex<Option<McpClient>> {
    CLIENT.get_or_init(|| Mutex::new(None))
}

fn ensure_client(app: &tauri::AppHandle) -> Result<(), String> {
    let mut slot = client_slot()
        .lock()
        .map_err(|_| "SERVER_START_FAILED: MCP state unavailable".to_string())?;
    if let Some(client) = slot.as_mut() {
        if client.alive() {
            return Ok(());
        }
        *slot = None;
    }
    *slot = Some(McpClient::start(app)?);
    Ok(())
}

// ---------------------------------------------------------------------------
// Formatted tool output parsing
// ---------------------------------------------------------------------------

fn plain_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut bounded: String = text.chars().take(limit.saturating_sub(1)).collect();
        bounded.push('…');
        bounded
    }
}

fn value_to_result(value: &Value) -> Option<crate::WebSearchResult> {
    if let Some(raw) = value.as_str() {
        let url = raw.trim();
        if url.starts_with("http://") || url.starts_with("https://") {
            return Some(crate::WebSearchResult {
                title: url.to_string(),
                url: url.to_string(),
                snippet: String::new(),
            });
        }
        return None;
    }
    let object = value.as_object()?;
    let url = object
        .get("url")
        .or_else(|| object.get("link"))
        .or_else(|| object.get("href"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))?
        .to_string();
    let title = object
        .get("title")
        .or_else(|| object.get("name"))
        .and_then(|v| v.as_str())
        .map(plain_text)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| url.clone());
    let snippet = object
        .get("snippet")
        .or_else(|| object.get("description"))
        .or_else(|| object.get("content"))
        .or_else(|| object.get("text"))
        .and_then(|v| v.as_str())
        .map(plain_text)
        .unwrap_or_default();
    Some(crate::WebSearchResult {
        title,
        url,
        snippet: truncate_chars(&snippet, 1200),
    })
}

fn parse_json_results(text: &str) -> Vec<crate::WebSearchResult> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('[') || trimmed.starts_with('{')) {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let entries = value
        .get("results")
        .and_then(|v| v.as_array())
        .or_else(|| value.get("items").and_then(|v| v.as_array()))
        .or_else(|| value.as_array())
        .cloned()
        .unwrap_or_default();
    entries
        .iter()
        .filter_map(value_to_result)
        .collect::<Vec<_>>()
}

fn flush_result_block(
    title: &mut String,
    url: &mut String,
    description: &mut String,
    content: &mut String,
    in_content: &mut bool,
    out: &mut Vec<crate::WebSearchResult>,
) {
    if !url.is_empty() && (url.starts_with("http://") || url.starts_with("https://")) {
        let display_title = if title.trim().is_empty() {
            url.clone()
        } else {
            plain_text(title)
        };
        let snippet = if !description.trim().is_empty() {
            description.clone()
        } else {
            content.clone()
        };
        out.push(crate::WebSearchResult {
            title: display_title,
            url: url.clone(),
            snippet: truncate_chars(&plain_text(&snippet), 1200),
        });
    }
    title.clear();
    url.clear();
    description.clear();
    content.clear();
    *in_content = false;
}

fn parse_formatted_results(text: &str) -> Vec<crate::WebSearchResult> {
    let mut out = Vec::new();
    let mut title = String::new();
    let mut url = String::new();
    let mut description = String::new();
    let mut content = String::new();
    let mut in_content = false;

    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "***" {
            flush_result_block(
                &mut title,
                &mut url,
                &mut description,
                &mut content,
                &mut in_content,
                &mut out,
            );
            continue;
        }
        if trimmed.starts_with('*') && trimmed.ends_with("**") && trimmed.len() > 4 {
            let inner = trimmed
                .trim_start_matches('*')
                .trim_end_matches("**")
                .trim();
            let inner = inner
                .split_once(". ")
                .map(|(_, rest)| rest.trim())
                .unwrap_or(inner);
            if !inner.is_empty() && inner != "Full Content:" && inner != "Content:" {
                if !url.is_empty() {
                    flush_result_block(
                        &mut title,
                        &mut url,
                        &mut description,
                        &mut content,
                        &mut in_content,
                        &mut out,
                    );
                }
                title = inner.to_string();
                continue;
            }
        }
        let lower = trimmed.to_lowercase();
        if let Some(rest) = trimmed.strip_prefix("URL:") {
            url = rest.trim().to_string();
            continue;
        }
        if lower.starts_with("description:") {
            description = trimmed
                .split_once(':')
                .map(|(_, rest)| rest.trim().to_string())
                .unwrap_or_default();
            continue;
        }
        if lower.starts_with("**full content:**")
            || lower.starts_with("**content:**")
            || lower == "full content:"
            || lower == "content:"
        {
            in_content = true;
            continue;
        }
        if in_content && content.chars().count() < 2400 {
            if !content.is_empty() {
                content.push(' ');
            }
            content.push_str(trimmed);
        }
    }
    flush_result_block(
        &mut title,
        &mut url,
        &mut description,
        &mut content,
        &mut in_content,
        &mut out,
    );
    out
}

pub(crate) fn parse_search_output(text: &str) -> Vec<crate::WebSearchResult> {
    let mut results = parse_json_results(text);
    if results.is_empty() {
        results = parse_formatted_results(text);
    }
    let mut seen = std::collections::HashSet::new();
    results
        .into_iter()
        .filter(|result| {
            !result.title.trim().is_empty()
                && !result.url.trim().is_empty()
                && seen.insert(result.url.trim().to_string())
        })
        .take(10)
        .collect()
}

// ---------------------------------------------------------------------------
// Public tool helpers
// ---------------------------------------------------------------------------

fn enabled(app: &tauri::AppHandle) -> bool {
    crate::config::load_runtime_config(app)
        .map(|config| config.web_search_mcp_enabled)
        .unwrap_or(false)
}

fn search_blocking(app: &tauri::AppHandle, query: &str, full: bool) -> Result<Vec<crate::WebSearchResult>, String> {
    if !enabled(app) {
        return Err("Web search MCP is disabled".into());
    }
    ensure_client(app)?;
    let mut slot = client_slot()
        .lock()
        .map_err(|_| "MCP state unavailable".to_string())?;
    let client = slot
        .as_mut()
        .ok_or_else(|| "MCP server is not running".to_string())?;
    let text = if full {
        client.call_tool(
            "full-web-search",
            json!({"query": query, "limit": 5, "includeContent": true, "maxContentLength": 4000}),
            Duration::from_secs(90),
        )?
    } else {
        client.call_tool(
            "get-web-search-summaries",
            json!({"query": query, "limit": 8}),
            Duration::from_secs(45),
        )?
    };
    let results = parse_search_output(&text);
    if results.is_empty() {
        return Err("Web search MCP returned no usable results".into());
    }
    Ok(results)
}

pub(crate) async fn search_web(
    app: &tauri::AppHandle,
    query: &str,
) -> Result<Vec<crate::WebSearchResult>, String> {
    if !enabled(app) {
        return Err("Web search MCP is disabled".into());
    }
    let app = app.clone();
    let query = query.to_string();
    tauri::async_runtime::spawn_blocking(move || search_blocking(&app, &query, false))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn fetch_page_blocking(app: &tauri::AppHandle, url: &str) -> Result<String, String> {
    if !enabled(app) {
        return Err("Web search MCP is disabled".into());
    }
    ensure_client(app)?;
    let mut slot = client_slot()
        .lock()
        .map_err(|_| "MCP state unavailable".to_string())?;
    let client = slot
        .as_mut()
        .ok_or_else(|| "MCP server is not running".to_string())?;
    client.call_tool(
        "get-single-web-page-content",
        json!({"url": url, "maxContentLength": 20000}),
        Duration::from_secs(45),
    )
}

pub(crate) async fn fetch_page_content(
    app: &tauri::AppHandle,
    url: &str,
) -> Result<String, String> {
    if !enabled(app) {
        return Err("Web search MCP is disabled".into());
    }
    let app = app.clone();
    let url = url.to_string();
    tauri::async_runtime::spawn_blocking(move || fetch_page_blocking(&app, &url))
        .await
        .map_err(|e| e.to_string())?
}

pub fn shutdown() {
    if let Ok(mut slot) = client_slot().lock() {
        *slot = None;
    }
}

// ---------------------------------------------------------------------------
// IPC commands
// ---------------------------------------------------------------------------

fn running_status() -> bool {
    let Ok(mut slot) = client_slot().lock() else {
        return false;
    };
    match slot.as_mut() {
        Some(client) => {
            if client.alive() {
                true
            } else {
                *slot = None;
                false
            }
        }
        None => false,
    }
}

#[tauri::command]
pub async fn web_search_mcp_status(
    app: tauri::AppHandle,
) -> Result<WebSearchMcpStatus, String> {
    crate::offload::read(move || web_search_mcp_status_blocking(app)).await
}

fn web_search_mcp_status_blocking(
    app: tauri::AppHandle,
) -> Result<WebSearchMcpStatus, String> {
    let enabled = enabled(&app);
    let node_available = node_available();
    let dir = install_dir(&app).map_err(|e| format!("STATUS_ERROR: {e}"))?;
    let installed = installed_at(&dir);
    let running = running_status();
    let browser_path = detect_browser_path(&app);
    let message = if !node_available {
        "Install Node.js 18 or newer to use web search MCP.".to_string()
    } else if !installed {
        "Web search MCP is not installed yet. Install it to enable richer web search.".to_string()
    } else if enabled && running {
        "Web search MCP is ready.".to_string()
    } else if enabled {
        "Web search MCP is enabled; start or use it to connect.".to_string()
    } else if installed {
        "Web search MCP is installed. Enable it to use it for web search.".to_string()
    } else {
        "Web search MCP is optional; built-in web search remains available.".to_string()
    };
    Ok(WebSearchMcpStatus {
        enabled,
        installed,
        running,
        node_available,
        browser_path,
        message,
    })
}

fn command_for(program: &str) -> Command {
    #[cfg(windows)]
    {
        if program == "npm" || program == "npx" {
            let mut command = Command::new("cmd");
            command.arg("/C").arg(program);
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
            return command;
        }
        let mut command = Command::new(program);
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(program)
    }
}

fn run_tool(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, String)],
) -> Result<(), String> {
    let mut command = command_for(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    let status = command
        .status()
        .map_err(|e| format!("Could not run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

fn tool_exists(program: &str) -> bool {
    let mut command = command_for(program);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.status().map(|status| status.success()).unwrap_or(false)
}

fn copy_dir_contents(source: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(source).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let destination = target.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir_contents(&entry.path(), &destination)?;
        } else {
            std::fs::copy(entry.path(), &destination).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract_zip(zip: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    if tool_exists("tar") {
        if run_tool("tar", &["-xf", &zip.to_string_lossy(), "-C", &target.to_string_lossy()], None, &[]).is_ok() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        let script = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip.to_string_lossy().replace('\'', "''"),
            target.to_string_lossy().replace('\'', "''")
        );
        run_tool(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
            None,
            &[],
        )?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        run_tool("unzip", &["-q", &zip.to_string_lossy(), "-d", &target.to_string_lossy()], None, &[])?;
        Ok(())
    }
}

fn download_source(dir: &Path, playwright_path: &str) -> Result<(), String> {
    // Prefer a shallow pinned git clone; fall back to the release zip when git
    // is unavailable.
    if tool_exists("git") && !dir.join("package.json").is_file() {
        let _ = std::fs::create_dir_all(dir);
        let clone_ok = run_tool(
            "git",
            &["clone", "--depth", "1", "--branch", PINNED_TAG, REPO_URL, &dir.to_string_lossy()],
            None,
            &[],
        )
        .is_ok();
        if clone_ok && dir.join("package.json").is_file() {
            return Ok(());
        }
    }
    if dir.join("package.json").is_file() {
        return Ok(());
    }
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let zip_path = temp.path().join("web-search-mcp.zip");
    let client = reqwest::blocking::Client::builder()
        .user_agent("Prism/1.0 (web-search-mcp installer)")
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client
        .get(ZIP_URL)
        .send()
        .map_err(|e| format!("Could not download web-search-mcp: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download web-search-mcp (HTTP {})",
            response.status().as_u16()
        ));
    }
    let mut file = std::fs::File::create(&zip_path).map_err(|e| e.to_string())?;
    std::io::copy(&mut response, &mut file).map_err(|e| e.to_string())?;
    drop(file);
    let extract_dir = temp.path().join("extracted");
    extract_zip(&zip_path, &extract_dir)?;
    let package_root = walkdir::WalkDir::new(&extract_dir)
        .max_depth(4)
        .into_iter()
        .filter_map(Result::ok)
        .find(|entry| entry.file_type().is_file() && entry.file_name() == "package.json")
        .and_then(|entry| entry.path().parent().map(Path::to_path_buf))
        .ok_or("Downloaded archive did not contain a package.json")?;
    let _ = std::fs::remove_dir_all(dir);
    copy_dir_contents(&package_root, dir)?;
    let _ = playwright_path;
    Ok(())
}

fn install_sync(app: &tauri::AppHandle) -> Result<WebSearchMcpInstallResult, String> {
    let dir = install_dir(app)?;
    if !node_available() {
        return Ok(WebSearchMcpInstallResult {
            ok: false,
            message: "Install Node.js 18 or newer, then try installing web search MCP again.".into(),
        });
    }
    if installed_at(&dir) {
        return Ok(WebSearchMcpInstallResult {
            ok: true,
            message: "Installed mrkrsl/web-search-mcp.".into(),
        });
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("INSTALL_ERROR: {e}"))?;
    let browser_dir = playwright_dir(app).map_err(|e| format!("INSTALL_ERROR: {e}"))?;
    std::fs::create_dir_all(&browser_dir).map_err(|e| format!("INSTALL_ERROR: {e}"))?;
    let browser_dir_string = browser_dir.to_string_lossy().to_string();
    if let Err(error) = download_source(&dir, &browser_dir_string) {
        return Ok(WebSearchMcpInstallResult {
            ok: false,
            message: format!("Could not download mrkrsl/web-search-mcp: {error}"),
        });
    }
    let envs = [
        ("PLAYWRIGHT_BROWSERS_PATH", browser_dir_string.clone()),
        ("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD", "1".to_string()),
        ("npm_config_yes", "true".to_string()),
    ];
    if let Err(error) = run_tool(
        "npm",
        &["install", "--no-audit", "--no-fund"],
        Some(&dir),
        &envs,
    ) {
        return Ok(WebSearchMcpInstallResult {
            ok: false,
            message: format!("npm install failed for web-search-mcp: {error}"),
        });
    }
    if !dist_index(&dir).is_file() {
        if let Err(error) = run_tool("npm", &["run", "build"], Some(&dir), &envs) {
            return Ok(WebSearchMcpInstallResult {
                ok: false,
                message: format!("Building web-search-mcp failed: {error}"),
            });
        }
    }
    if !installed_at(&dir) {
        return Ok(WebSearchMcpInstallResult {
            ok: false,
            message: "web-search-mcp installed but dist/index.js was not produced.".into(),
        });
    }
    // Install one shared Chromium into Prism's Playwright cache when absent.
    if scan_playwright_chromium(&browser_dir).is_none() && tool_exists("npx") {
        let install_envs = [
            ("PLAYWRIGHT_BROWSERS_PATH", browser_dir_string.clone()),
            ("npm_config_yes", "true".to_string()),
        ];
        let _ = run_tool(
            "npx",
            &["playwright", "install", "chromium"],
            Some(&dir),
            &install_envs,
        );
    }
    Ok(WebSearchMcpInstallResult {
        ok: true,
        message: "Installed mrkrsl/web-search-mcp.".into(),
    })
}

#[tauri::command]
pub async fn web_search_mcp_install(
    app: tauri::AppHandle,
) -> Result<WebSearchMcpInstallResult, String> {
    tauri::async_runtime::spawn_blocking(move || install_sync(&app))
        .await
        .map_err(|e| format!("INSTALL_ERROR: {e}"))?
}

#[tauri::command]
pub async fn web_search_mcp_set_enabled(
    app: tauri::AppHandle,
    request: WebSearchMcpSetEnabledRequest,
) -> Result<WebSearchMcpEnabledResult, String> {
    let enabled = request.enabled;
    let writing = app.clone();
    crate::offload::write(move || {
        crate::config::update_runtime_config(&writing, |config| {
            config.web_search_mcp_enabled = enabled;
            true
        })
        .map_err(|e| format!("CONFIG_WRITE_FAILED: {e}"))
    })
    .await?;
    if !enabled {
        shutdown();
        return Ok(WebSearchMcpEnabledResult {
            enabled: false,
            running: false,
        });
    }
    let dir = install_dir(&app).map_err(|e| format!("SERVER_START_FAILED: {e}"))?;
    if !node_available() || !installed_at(&dir) {
        return Ok(WebSearchMcpEnabledResult {
            enabled: true,
            running: false,
        });
    }
    let worker_app = app.clone();
    let started = tauri::async_runtime::spawn_blocking(move || ensure_client(&worker_app))
        .await
        .map_err(|e| format!("SERVER_START_FAILED: {e}"))?;
    match started {
        Ok(()) => Ok(WebSearchMcpEnabledResult {
            enabled: true,
            running: running_status(),
        }),
        Err(error) => {
            if error.starts_with("SERVER_START_FAILED") {
                Err(error)
            } else {
                Err(format!("SERVER_START_FAILED: {error}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_detection_requires_built_dist_and_package() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!installed_at(dir.path()));
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        assert!(!installed_at(dir.path()));
        std::fs::create_dir_all(dir.path().join("dist")).unwrap();
        std::fs::write(dist_index(dir.path()), "console.log('ok')").unwrap();
        assert!(installed_at(dir.path()));
    }

    #[test]
    fn parses_formatted_summary_and_full_search_blocks() {
        let text = "Search summaries for \"rust async\" with 2 results:\n\n\
**1. Tokio Tutorial**\nURL: https://tokio.rs/tokio/tutorial\nDescription: Async runtime guide.\n\n---\n\n\
**2. Rust Async Book**\nURL: https://rust-lang.github.io/async-book/\nDescription: Async programming in Rust.\n\n---\n";
        let results = parse_search_output(text);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Tokio Tutorial");
        assert_eq!(results[0].url, "https://tokio.rs/tokio/tutorial");
        assert_eq!(results[0].snippet, "Async runtime guide.");
        assert_eq!(results[1].url, "https://rust-lang.github.io/async-book/");

        let full = "Search completed for \"q\" with 1 results:\n\n\
**1. Example Article**\nURL: https://example.com/a\nDescription: Short summary\n\n\
**Full Content:**\nThis is a much longer extracted page body.\n\n---\n";
        let results = parse_search_output(full);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].snippet, "Short summary");
    }

    #[test]
    fn parses_json_tool_results_and_deduplicates() {
        let text = r#"{"results":[
            {"title":"One","url":"https://example.com/1","snippet":"first"},
            {"title":"Duplicate","url":"https://example.com/1","snippet":"dup"},
            {"title":"Bad","url":"file:///etc/passwd"}
        ]}"#;
        let results = parse_search_output(text);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "One");
        assert_eq!(results[0].snippet, "first");
    }

    #[test]
    fn tool_result_text_joins_content_items() {
        let result = json!({"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]});
        assert_eq!(tool_result_text(&result), "a\nb");
        assert_eq!(tool_result_text(&json!({"text": "raw"})), "raw");
        assert_eq!(tool_result_text(&json!({})), "");
    }

    #[test]
    fn parse_empty_output_yields_no_results() {
        assert!(parse_search_output("").is_empty());
        assert!(parse_search_output("Search returned no results").is_empty());
    }

    #[test]
    fn wire_shapes_match_contract() {
        let status = serde_json::to_value(WebSearchMcpStatus {
            enabled: true,
            installed: true,
            running: true,
            node_available: true,
            browser_path: Some("C:\\Chrome\\chrome.exe".into()),
            message: "Ready".into(),
        })
        .unwrap();
        assert_eq!(status["nodeAvailable"], true);
        assert_eq!(status["browserPath"], "C:\\Chrome\\chrome.exe");
        let result = serde_json::to_value(WebSearchMcpEnabledResult {
            enabled: true,
            running: false,
        })
        .unwrap();
        assert_eq!(result["enabled"], true);
        assert_eq!(result["running"], false);
    }
}
