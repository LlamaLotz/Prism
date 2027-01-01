//! Two-way AI provider onboarding: OAuth 2.0 Authorization Code + PKCE over
//! an ephemeral loopback listener, credential refresh, and provider probes.
//!
//! Secrets never cross the IPC boundary. OAuth payloads live in the OS keychain
//! under an opaque reference (`oauth:<provider>:<uuid>`); the frontend only ever
//! receives the reference, account label and expiry.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

const KEYCHAIN_SERVICE: &str = "com.prism.app.models";
const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);
/// Token endpoint kept for legacy stored Google OAuth records that still
/// refresh in the keychain; new Google connections use a Gemini API key.
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_AI_STUDIO_URL: &str = "https://aistudio.google.com/apikey";
const OPENROUTER_AUTH_URL: &str = "https://openrouter.ai/auth";
const OPENROUTER_EXCHANGE_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/auth/key";
// Kilo AI Gateway
const KILO_DEVICE_AUTH_CODES_URL: &str = "https://api.kilo.ai/api/device-auth/codes";
const KILO_DEFAULT_BASE: &str = "https://ai-gateway.kilo.ai/api/v1";
const KILO_DEVICE_CODE_DEFAULT_EXPIRES_IN: u64 = 300;
const KILO_DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(2);
// OpenAI Sign in with ChatGPT (SIWC)
const OPENAI_AUTH_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const OPENAI_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const OPENAI_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const OPENAI_RESOURCE: &str = "https://api.openai.com/v1";
const BUILD_OPENAI_CLIENT_ID: Option<&str> = option_env!("PRISM_OPENAI_CLIENT_ID");
const OPENAI_HOST_METADATA_FILE: &str = "openai-oauth-host.json";

// ---------------------------------------------------------------------------
// Wire types (docs/IPC_CONTRACT.md)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AuthStartOAuthRequest {
    #[serde(default)]
    pub provider: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OAuthSession {
    pub auth_mode: String,
    pub provider: String,
    pub account_label: String,
    pub credential_ref: String,
    pub expires_at: Option<i64>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AuthDisconnectRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub credential_ref: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct AuthDisconnectResponse {
    pub ok: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthCapabilities {
    pub openrouter_oauth_available: bool,
    pub kilo_oauth_available: bool,
    pub openai_oauth_available: bool,
    pub google_oauth_available: bool,
    pub google_ai_studio_url: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTestRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub credential_ref: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub auth_mode: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub detected_model: Option<String>,
    pub error: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderListModelsRequest {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub credential_ref: Option<String>,
    #[serde(default)]
    pub auth_mode: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub supports_vision: bool,
    pub supports_tools: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProviderModelsResponse {
    pub models: Vec<ModelInfo>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DetectedLocalProvider {
    pub id: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub available: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct DetectLocalProvidersResponse {
    pub providers: Vec<DetectedLocalProvider>,
}

// ---------------------------------------------------------------------------
// Stored OAuth credential (keychain JSON)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct StoredOAuth {
    provider: String,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
    #[serde(default)]
    account_label: String,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    token_endpoint: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

// ---------------------------------------------------------------------------
// PKCE helpers
// ---------------------------------------------------------------------------

/// Generates a 64-character RFC 7636 code verifier using 244 bits of UUIDv4
/// entropy. The unreserved alphabet is `[A-Za-z0-9-._~]`.
pub(crate) fn generate_code_verifier() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub(crate) fn code_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn new_state() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Constant-time-ish state comparison. Empty expected state never validates.
pub(crate) fn validate_state(expected: &str, received: &str) -> bool {
    let a = expected.as_bytes();
    let b = received.as_bytes();
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Browser + loopback callback
// ---------------------------------------------------------------------------

/// Only web URLs are opened in the system browser: HTTPS anywhere, or the
/// loopback HTTP callback used by local OAuth tooling. Everything else
/// (`file:`, `javascript:`, custom schemes) is rejected before spawning.
pub(crate) fn allowed_browser_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c == '"') {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str() == Some("127.0.0.1"),
        _ => false,
    }
}

/// Arguments passed to the shell-free Windows URL handler. `rundll32.exe`
/// invokes the registered protocol handler directly, so `&`, `=`, `%` and
/// other OAuth query characters arrive at the browser untouched (no `cmd.exe`
/// quoting or metacharacter parsing).
pub(crate) fn windows_browser_args(url: &str) -> [String; 2] {
    ["url.dll,FileProtocolHandler".to_string(), url.to_string()]
}

fn open_system_browser(url: &str) -> Result<(), String> {
    if !allowed_browser_url(url) {
        return Err("OAUTH_FAILED: Refusing to open an unsafe browser URL.".into());
    }
    launch_browser(url)
}

const MAX_EXTERNAL_URL: usize = 8192;

/// A link from a note, a chat or a source, as it may be handed to the system:
/// a web page or an email address. Returns the normalised spelling.
fn external_url(url: &str) -> Option<String> {
    // Checked first: the parser drops tabs and line breaks without a word.
    if url.len() > MAX_EXTERNAL_URL || url.chars().any(char::is_control) {
        return None;
    }
    let parsed = reqwest::Url::parse(url).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let addressed = match parsed.scheme() {
        "http" | "https" => parsed.host_str().is_some_and(|host| !host.is_empty()),
        "mailto" => parsed.path().split(',').all(|address| {
            address
                .split_once('@')
                .is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty())
        }),
        _ => false,
    };
    let normalised = String::from(parsed);
    (addressed && normalised.len() <= MAX_EXTERNAL_URL).then_some(normalised)
}

/// Opens a web page or an email link in the user's default program.
pub(crate) fn open_external(url: &str) -> Result<(), String> {
    let url = external_url(url).ok_or("This link cannot be opened.")?;
    launch_browser(&url)
}

/// Hands `url` to the system without a shell. Callers check it first.
fn launch_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32.exe")
            .args(windows_browser_args(url))
            .spawn()
            .map_err(|e| format!("Could not open the system browser: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| format!("Could not open the system browser: {e}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|e| format!("Could not open the system browser: {e}"))?;
        Ok(())
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(
                urlencoding::decode(value)
                    .map(|value| value.into_owned())
                    .unwrap_or_else(|_| value.replace('+', " ")),
            );
        }
    }
    None
}

fn parse_callback_target(target: &str) -> Option<(&str, &str)> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path == "/callback" || path == "/oauth/callback" || path == "/" {
        Some((path, query))
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OAuthCallback {
    code: String,
    client_id: Option<String>,
}

fn parse_oauth_callback_query(query: &str) -> Option<OAuthCallback> {
    let code = query_param(query, "code").filter(|code| !code.is_empty())?;
    let client_id = query_param(query, "client_id")
        .map(|client_id| client_id.trim().to_string())
        .filter(|client_id| !client_id.is_empty());
    Some(OAuthCallback { code, client_id })
}

/// Blocks until the loopback callback delivers `code` (and, for dynamic
/// local-app registration such as OpenAI SIWC, the issued `client_id`), or the
/// timeout expires.
fn wait_for_oauth_callback(
    listener: &TcpListener,
    expected_state: &str,
    require_state: bool,
) -> Result<OAuthCallback, String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    let deadline = Instant::now() + OAUTH_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            return Err("OAUTH_TIMEOUT: The sign-in window timed out. Try again.".into());
        }
        match listener.accept() {
            Ok((mut socket, _)) => {
                let _ = socket.set_nonblocking(false);
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = socket.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let request = String::from_utf8_lossy(&buf[..n]);
                let first_line = request.lines().next().unwrap_or("");
                let target = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("");
                let Some((_, query)) = parse_callback_target(target) else {
                    let body = "Not found";
                    let _ = write!(
                        socket,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    continue;
                };
                let respond = |socket: &mut TcpStream, body: &str| {
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                };
                if let Some(error) = query_param(query, "error") {
                    let cancelled = error == "access_denied";
                    let body = "<html><body><p>Sign-in was not completed. You can close this window.</p></body></html>";
                    respond(&mut socket, body);
                    return Err(if cancelled {
                        "OAUTH_CANCELLED: Sign-in was cancelled.".into()
                    } else {
                        format!("OAUTH_FAILED: Provider returned '{error}'.")
                    });
                }
                let received_state = query_param(query, "state");
                let state_valid = match received_state {
                    Some(received) => validate_state(expected_state, &received),
                    None => !require_state,
                };
                if !state_valid {
                    respond(
                        &mut socket,
                        "<html><body><p>Invalid sign-in state. Return to Prism and try again.</p></body></html>",
                    );
                    return Err("OAUTH_FAILED: OAuth state mismatch.".into());
                }
                let Some(callback) = parse_oauth_callback_query(query) else {
                    respond(
                        &mut socket,
                        "<html><body><p>Missing authorization code. Return to Prism and try again.</p></body></html>",
                    );
                    return Err("OAUTH_FAILED: Provider did not return an authorization code.".into());
                };
                respond(
                    &mut socket,
                    "<html><body style=\"font-family:system-ui;padding:2rem\"><h2>Prism is connected</h2><p>You can close this window and return to Prism.</p></body></html>",
                );
                return Ok(callback);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(error) => return Err(format!("OAUTH_FAILED: {error}")),
        }
    }
}

fn keyring_entry(reference: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, reference)
        .map_err(|_| "KEYCHAIN_ERROR: System credential store unavailable.".to_string())
}

fn store_keychain(reference: &str, value: &str) -> Result<(), String> {
    let entry = keyring_entry(reference)?;
    entry
        .set_password(value)
        .map_err(|_| "KEYCHAIN_ERROR: Could not save the credential to the system keychain.".to_string())
}

fn delete_keychain(reference: &str) -> Result<(), String> {
    let entry = keyring_entry(reference)?;
    match entry.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("KEYCHAIN_ERROR: Could not remove the credential from the system keychain.".into()),
    }
}

fn keychain_value(reference: &str) -> Result<String, String> {
    let entry = keyring_entry(reference)?;
    entry
        .get_password()
        .map_err(|_| "credential-store lookup failed".to_string())
}

// ---------------------------------------------------------------------------
// OAuth flows
// ---------------------------------------------------------------------------

fn decode_jwt_email(id_token: &str, fallback_prefix: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("email")
        .and_then(|v| v.as_str())
        .filter(|email| !email.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("sub")
                .and_then(|v| v.as_str())
                .filter(|sub| !sub.trim().is_empty())
                .map(|sub| format!("{fallback_prefix} {sub}"))
        })
}

// ---------------------------------------------------------------------------
// Kilo AI Gateway device authorization flow
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct KiloDeviceCode {
    code: String,
    verification_url: String,
    expires_in: u64,
}

fn json_string_field(value: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(|v| v.as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn json_u64_field(value: &serde_json::Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        let Some(field) = value.get(*key) else {
            continue;
        };
        if let Some(number) = field.as_u64() {
            return Some(number);
        }
        if let Some(number) = field.as_i64() {
            if number >= 0 {
                return Some(number as u64);
            }
        }
        if let Some(text) = field.as_str() {
            if let Ok(number) = text.trim().parse::<u64>() {
                return Some(number);
            }
        }
    }
    None
}

fn parse_kilo_device_code_response(value: &serde_json::Value) -> Result<KiloDeviceCode, String> {
    let code = json_string_field(value, &["code", "user_code", "device_code"])
        .ok_or_else(|| "OAUTH_FAILED: Kilo AI Gateway returned no device code.".to_string())?;
    let verification_url = json_string_field(value, &["verificationUrl", "verification_url"])
        .unwrap_or_else(|| {
            format!(
                "https://app.kilo.ai/device?code={}",
                urlencoding::encode(&code)
            )
        });
    let expires_in = json_u64_field(value, &["expiresIn", "expires_in"])
        .unwrap_or(KILO_DEVICE_CODE_DEFAULT_EXPIRES_IN)
        .clamp(30, KILO_DEVICE_CODE_DEFAULT_EXPIRES_IN);
    Ok(KiloDeviceCode {
        code,
        verification_url,
        expires_in,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KiloDeviceToken {
    token: String,
    account_label: String,
}

fn parse_kilo_device_token_response(value: &serde_json::Value) -> Result<KiloDeviceToken, String> {
    let token = json_string_field(value, &["token", "access_token", "apiKey"])
        .ok_or_else(|| "OAUTH_FAILED: Kilo AI Gateway approved the code but returned no token.".to_string())?;
    let account_label = json_string_field(value, &["userEmail", "email"])
        .or_else(|| {
            value
                .get("user")
                .and_then(|user| user.get("email"))
                .and_then(|email| email.as_str())
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Kilo account".to_string());
    Ok(KiloDeviceToken {
        token,
        account_label,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum KiloDevicePoll {
    Pending,
    Approved(KiloDeviceToken),
}

fn classify_kilo_poll_response(status: u16, body: &str) -> Result<KiloDevicePoll, String> {
    match status {
        202 => Ok(KiloDevicePoll::Pending),
        403 => Err("OAUTH_CANCELLED: Kilo AI Gateway sign-in was denied.".into()),
        410 => Err("OAUTH_TIMEOUT: Kilo sign-in code expired. Try again.".into()),
        200 => {
            let value: serde_json::Value = serde_json::from_str(body).map_err(|_| {
                "OAUTH_FAILED: Kilo AI Gateway returned an invalid token response.".to_string()
            })?;
            Ok(KiloDevicePoll::Approved(parse_kilo_device_token_response(
                &value,
            )?))
        }
        // Transient upstream hiccups keep polling until the code expires.
        429 | 500..=599 => Ok(KiloDevicePoll::Pending),
        other => Err(format!(
            "OAUTH_FAILED: Kilo AI Gateway device authorization failed (HTTP {other})."
        )),
    }
}

fn oauth_kilo(app: &tauri::AppHandle) -> Result<OAuthSession, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    let response = client
        .post(KILO_DEVICE_AUTH_CODES_URL)
        .header("Accept", "application/json")
        .json(&serde_json::json!({}))
        .send()
        .map_err(|e| format!("OAUTH_FAILED: Could not reach Kilo AI Gateway: {e}"))?;
    let status = response.status();
    let body = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "OAUTH_FAILED: Kilo AI Gateway rejected device authorization ({}).",
            status.as_u16()
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&body).map_err(|_| {
        "OAUTH_FAILED: Kilo AI Gateway returned an invalid device authorization response."
            .to_string()
    })?;
    let device = parse_kilo_device_code_response(&value)?;

    // Best-effort telemetry: a failed event emission must never cancel sign-in.
    let _ = app.emit(
        "oauth-device-code",
        serde_json::json!({
            "provider": "kilo",
            "code": device.code,
            "verificationUrl": device.verification_url,
            "expiresIn": device.expires_in,
        }),
    );
    open_system_browser(&device.verification_url)?;

    let poll_url = format!(
        "{}/{}",
        KILO_DEVICE_AUTH_CODES_URL,
        urlencoding::encode(&device.code)
    );
    let deadline = Instant::now() + Duration::from_secs(device.expires_in);
    loop {
        if Instant::now() >= deadline {
            return Err("OAUTH_TIMEOUT: Kilo sign-in code expired. Try again.".into());
        }
        let response = client
            .get(&poll_url)
            .header("Accept", "application/json")
            .send()
            .map_err(|e| format!("OAUTH_FAILED: Could not poll Kilo AI Gateway: {e}"))?;
        let status = response.status().as_u16();
        let body = response.text().unwrap_or_default();
        match classify_kilo_poll_response(status, &body)? {
            KiloDevicePoll::Pending => {}
            KiloDevicePoll::Approved(token) => {
                let credential_ref = format!("oauth:kilo:{}", uuid::Uuid::new_v4());
                let record = StoredOAuth {
                    provider: "kilo".into(),
                    access_token: token.token,
                    refresh_token: None,
                    expires_at: None,
                    account_label: token.account_label.clone(),
                    client_id: None,
                    client_secret: None,
                    token_endpoint: None,
                };
                store_keychain(
                    &credential_ref,
                    &serde_json::to_string(&record)
                        .map_err(|e| format!("OAUTH_FAILED: {e}"))?,
                )?;
                return Ok(OAuthSession {
                    auth_mode: "oauth".into(),
                    provider: "kilo".into(),
                    account_label: token.account_label,
                    credential_ref,
                    expires_at: None,
                });
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("OAUTH_TIMEOUT: Kilo sign-in code expired. Try again.".into());
        }
        std::thread::sleep(KILO_DEVICE_POLL_INTERVAL.min(deadline - now));
    }
}

// ---------------------------------------------------------------------------
// OpenAI Sign in with ChatGPT (SIWC) dynamic local-app OAuth flow
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
struct OpenAiHostMetadata {
    #[serde(default)]
    ext_agent_host_id: String,
    #[serde(default)]
    issued_client_id: Option<String>,
}

fn openai_host_metadata_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("OAUTH_FAILED: Could not resolve the app data directory: {e}"))?;
    Ok(dir.join(OPENAI_HOST_METADATA_FILE))
}

fn save_openai_host_metadata(path: &Path, metadata: &OpenAiHostMetadata) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("OAUTH_FAILED: Could not create the OAuth metadata directory: {e}"))?;
    }
    let raw = serde_json::to_string_pretty(metadata)
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    std::fs::write(path, raw)
        .map_err(|e| format!("OAUTH_FAILED: Could not save OAuth host metadata: {e}"))
}

fn load_or_init_openai_host_metadata(path: &Path) -> Result<OpenAiHostMetadata, String> {
    let mut metadata = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<OpenAiHostMetadata>(&raw).ok())
        .unwrap_or_default();
    let mut changed = false;
    if metadata.ext_agent_host_id.trim().is_empty() {
        metadata.ext_agent_host_id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        changed = true;
    }
    if metadata
        .issued_client_id
        .as_deref()
        .is_some_and(|client_id| client_id.trim().is_empty())
    {
        metadata.issued_client_id = None;
        changed = true;
    }
    if changed {
        save_openai_host_metadata(path, &metadata)?;
    }
    Ok(metadata)
}

fn resolve_openai_client_id(
    env_client_id: Option<&str>,
    build_client_id: Option<&str>,
    issued_client_id: Option<&str>,
) -> String {
    [env_client_id, build_client_id, issued_client_id]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|client_id| !client_id.is_empty())
        .unwrap_or(OPENAI_DYNAMIC_CLIENT_ID)
        .to_string()
}

fn build_openai_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    code_challenge: &str,
    ext_agent_host_id: &str,
) -> Result<String, String> {
    let mut url =
        reqwest::Url::parse(OPENAI_AUTH_URL).map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", client_id);
        pairs.append_pair("redirect_uri", redirect_uri);
        pairs.append_pair("scope", OPENAI_SCOPES);
        pairs.append_pair("resource", OPENAI_RESOURCE);
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("state", state);
        pairs.append_pair("nonce", nonce);
        pairs.append_pair("ext_agent_host_id", ext_agent_host_id);
        if client_id == OPENAI_DYNAMIC_CLIENT_ID {
            pairs.append_pair("agent_name_hint", "Prism");
        }
    }
    Ok(url.to_string())
}

fn openai_token_form<'a>(
    code: &'a str,
    redirect_uri: &'a str,
    client_id: &'a str,
    code_verifier: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", code_verifier),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenAiToken {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
    account_label: String,
}

fn parse_openai_token_response(
    value: &serde_json::Value,
    issued_at_ms: i64,
) -> Result<OpenAiToken, String> {
    let access_token = json_string_field(value, &["access_token"])
        .ok_or_else(|| "OAUTH_FAILED: OpenAI returned no access token.".to_string())?;
    let refresh_token = value
        .get("refresh_token")
        .and_then(|token| token.as_str())
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    let expires_at = json_u64_field(value, &["expires_in"])
        .map(|seconds| issued_at_ms + (seconds as i64) * 1000);
    let account_label = value
        .get("id_token")
        .and_then(|token| token.as_str())
        .and_then(|token| decode_jwt_email(token, "ChatGPT account"))
        .or_else(|| json_string_field(value, &["email"]))
        .or_else(|| {
            value
                .get("user")
                .and_then(|user| user.get("email"))
                .and_then(|email| email.as_str())
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "ChatGPT account".to_string());
    Ok(OpenAiToken {
        access_token,
        refresh_token,
        expires_at,
        account_label,
    })
}

fn oauth_openai(app: &tauri::AppHandle) -> Result<OAuthSession, String> {
    let metadata_path = openai_host_metadata_path(app)?;
    let mut metadata = load_or_init_openai_host_metadata(&metadata_path)?;
    let runtime_env = std::env::var("PRISM_OPENAI_CLIENT_ID").ok();
    let client_id = resolve_openai_client_id(
        runtime_env.as_deref(),
        BUILD_OPENAI_CLIENT_ID,
        metadata.issued_client_id.as_deref(),
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("OAUTH_FAILED: Could not open the local callback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let verifier = generate_code_verifier();
    let challenge = code_challenge_s256(&verifier);
    let state = new_state();
    let nonce = new_state();
    let authorize_url = build_openai_authorize_url(
        &client_id,
        &redirect_uri,
        &state,
        &nonce,
        &challenge,
        &metadata.ext_agent_host_id,
    )?;
    open_system_browser(&authorize_url)?;
    let callback = wait_for_oauth_callback(&listener, &state, true)?;
    let token_client_id = match callback
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|issued| !issued.is_empty())
    {
        Some(issued) => {
            if metadata.issued_client_id.as_deref() != Some(issued) {
                metadata.issued_client_id = Some(issued.to_string());
                save_openai_host_metadata(&metadata_path, &metadata)?;
            }
            issued.to_string()
        }
        None => client_id,
    };

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    let form = openai_token_form(&callback.code, &redirect_uri, &token_client_id, &verifier);
    let response = client
        .post(OPENAI_TOKEN_URL)
        .form(&form)
        .send()
        .map_err(|e| format!("OAUTH_FAILED: Could not reach OpenAI: {e}"))?;
    let status = response.status();
    let body = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "OAUTH_FAILED: OpenAI rejected the sign-in ({}).",
            status.as_u16()
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| "OAUTH_FAILED: OpenAI returned an invalid token response.".to_string())?;
    let token = parse_openai_token_response(&value, now_ms())?;
    let credential_ref = format!("oauth:openai:{}", uuid::Uuid::new_v4());
    let record = StoredOAuth {
        provider: "openai".into(),
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: token.expires_at,
        account_label: token.account_label.clone(),
        client_id: Some(token_client_id),
        client_secret: None,
        token_endpoint: Some(OPENAI_TOKEN_URL.to_string()),
    };
    store_keychain(
        &credential_ref,
        &serde_json::to_string(&record).map_err(|e| format!("OAUTH_FAILED: {e}"))?,
    )?;
    Ok(OAuthSession {
        auth_mode: "oauth".into(),
        provider: "openai".into(),
        account_label: token.account_label,
        credential_ref,
        expires_at: token.expires_at,
    })
}

fn oauth_openrouter() -> Result<OAuthSession, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("OAUTH_FAILED: Could not open the local callback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let verifier = generate_code_verifier();
    let challenge = code_challenge_s256(&verifier);
    let state = new_state();
    let mut auth_url = reqwest::Url::parse(OPENROUTER_AUTH_URL)
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    auth_url
        .query_pairs_mut()
        .append_pair("callback_url", &redirect_uri)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state);
    open_system_browser(auth_url.as_str())?;
    let code = wait_for_oauth_callback(&listener, &state, false)?.code;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?;
    let response = client
        .post(OPENROUTER_EXCHANGE_URL)
        .header(
            "HTTP-Referer",
            crate::knowledge::models::OPENROUTER_HTTP_REFERER,
        )
        .header("X-Title", crate::knowledge::models::OPENROUTER_X_TITLE)
        .json(&serde_json::json!({
            "code": code,
            "code_verifier": verifier,
            "code_challenge_method": "S256",
        }))
        .send()
        .map_err(|e| format!("OAUTH_FAILED: Could not reach OpenRouter: {e}"))?;
    let status = response.status();
    let body = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "OAUTH_FAILED: OpenRouter rejected the sign-in ({}).",
            status.as_u16()
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| "OAUTH_FAILED: OpenRouter returned an invalid token response.".to_string())?;
    let key = value
        .get("key")
        .and_then(|v| v.as_str())
        .or_else(|| value.get("api_key").and_then(|v| v.as_str()))
        .filter(|key| !key.trim().is_empty())
        .ok_or("OAUTH_FAILED: OpenRouter returned no API key.")?
        .trim()
        .to_string();
    let mut account_label = value
        .get("user_id")
        .and_then(|v| v.as_str())
        .map(|id| format!("OpenRouter account {id}"))
        .unwrap_or_else(|| "OpenRouter account".to_string());
    // Best-effort profile label; the API key is already valid.
    if let Ok(profile) = client
        .get(OPENROUTER_KEY_URL)
        .header(
            "HTTP-Referer",
            crate::knowledge::models::OPENROUTER_HTTP_REFERER,
        )
        .header("X-Title", crate::knowledge::models::OPENROUTER_X_TITLE)
        .bearer_auth(&key)
        .timeout(Duration::from_secs(8))
        .send()
    {
        if profile.status().is_success() {
            if let Ok(value) = profile.json::<serde_json::Value>() {
                if let Some(label) = value["data"]["label"]
                    .as_str()
                    .or_else(|| value["data"]["email"].as_str())
                    .or_else(|| value["data"]["name"].as_str())
                {
                    if !label.trim().is_empty() {
                        account_label = label.trim().to_string();
                    }
                }
            }
        }
    }
    let credential_ref = format!("oauth:openrouter:{}", uuid::Uuid::new_v4());
    let record = StoredOAuth {
        provider: "openrouter".into(),
        access_token: key,
        refresh_token: None,
        expires_at: None,
        account_label: account_label.clone(),
        client_id: None,
        client_secret: None,
        token_endpoint: None,
    };
    store_keychain(
        &credential_ref,
        &serde_json::to_string(&record).map_err(|e| format!("OAUTH_FAILED: {e}"))?,
    )?;
    Ok(OAuthSession {
        auth_mode: "oauth".into(),
        provider: "openrouter".into(),
        account_label,
        credential_ref,
        expires_at: None,
    })
}

/// Clear message for legacy callers that still try Google browser OAuth:
/// Google Gemini uses an API key from Google AI Studio instead.
fn google_oauth_removed_message() -> String {
    format!(
        "INVALID_PROVIDER: Google OAuth sign-in is no longer available. Add a Google Gemini API key from Google AI Studio ({GOOGLE_AI_STUDIO_URL}) in Settings → AI assistant."
    )
}

#[tauri::command]
pub fn auth_capabilities() -> Result<AuthCapabilities, String> {
    Ok(AuthCapabilities {
        openrouter_oauth_available: true,
        kilo_oauth_available: true,
        openai_oauth_available: true,
        google_oauth_available: false,
        google_ai_studio_url: GOOGLE_AI_STUDIO_URL.to_string(),
    })
}

fn normalize_oauth_provider(provider: &str) -> Result<&'static str, String> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openrouter" => Ok("openrouter"),
        "kilo" | "kilocode" => Ok("kilo"),
        "openai" | "chatgpt" => Ok("openai"),
        "google" => Err(google_oauth_removed_message()),
        other => Err(format!(
            "INVALID_PROVIDER: {other} does not support OAuth sign-in."
        )),
    }
}

#[tauri::command]
pub async fn auth_start_oauth(
    app: tauri::AppHandle,
    request: AuthStartOAuthRequest,
) -> Result<OAuthSession, String> {
    let provider = normalize_oauth_provider(&request.provider)?;
    tauri::async_runtime::spawn_blocking(move || match provider {
        "openrouter" => oauth_openrouter(),
        "kilo" => oauth_kilo(&app),
        "openai" => oauth_openai(&app),
        _ => Err(format!(
            "INVALID_PROVIDER: {provider} does not support OAuth sign-in."
        )),
    })
    .await
    .map_err(|e| format!("OAUTH_FAILED: {e}"))?
}

#[tauri::command]
pub async fn auth_disconnect(
    app: tauri::AppHandle,
    request: AuthDisconnectRequest,
) -> Result<AuthDisconnectResponse, String> {
    crate::offload::write(move || auth_disconnect_blocking(app, request)).await
}

fn auth_disconnect_blocking(
    app: tauri::AppHandle,
    request: AuthDisconnectRequest,
) -> Result<AuthDisconnectResponse, String> {
    let provider = request.provider.trim();
    if provider.is_empty() {
        return Err("INVALID_PROVIDER: A provider is required.".into());
    }
    let reference = request.credential_ref.trim();
    if !reference.is_empty() {
        delete_keychain(reference)?;
        // Clearing any saved metadata bound to this reference is best-effort.
        let _ = crate::config::update_runtime_config(&app, |cfg| {
            let mut changed = false;
            let clear = |config: &mut crate::config::OmniRouteConfig| {
                if config.credential_ref == reference {
                    config.credential_ref.clear();
                    config.auth_mode = crate::config::default_auth_mode();
                    config.account_label = None;
                    config.oauth_provider = None;
                    config.token_expires_at = None;
                    true
                } else {
                    false
                }
            };
            changed |= clear(&mut cfg.omni_route);
            for profile in &mut cfg.models.providers {
                changed |= clear(&mut profile.config);
            }
            changed
        });
    }
    Ok(AuthDisconnectResponse { ok: true })
}

// ---------------------------------------------------------------------------
// Credential resolution + refresh
// ---------------------------------------------------------------------------

static REFRESH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn parse_oauth_record(raw: &str) -> Option<StoredOAuth> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let record: StoredOAuth = serde_json::from_value(value).ok()?;
    (!record.access_token.is_empty()).then_some(record)
}

fn needs_refresh(record: &StoredOAuth, now_ms: i64) -> bool {
    record.refresh_token.is_some()
        && record
            .expires_at
            .is_some_and(|expires| expires <= now_ms + 60_000)
}

fn refresh_form(record: &StoredOAuth) -> Result<Vec<(String, String)>, String> {
    let refresh_token = record
        .refresh_token
        .clone()
        .ok_or_else(|| "no refresh token".to_string())?;
    let client_id = record
        .client_id
        .clone()
        .ok_or_else(|| "missing OAuth client id".to_string())?;
    let mut form = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("refresh_token".to_string(), refresh_token),
        ("client_id".to_string(), client_id),
    ];
    if let Some(secret) = &record.client_secret {
        form.push(("client_secret".to_string(), secret.clone()));
    }
    Ok(form)
}

fn apply_refresh_response(record: &mut StoredOAuth, value: &serde_json::Value) -> Result<(), String> {
    let token = value
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "OAuth refresh returned no access token".to_string())?;
    record.access_token = token.to_string();
    if let Some(refresh) = value.get("refresh_token").and_then(|v| v.as_str()) {
        if !refresh.is_empty() {
            record.refresh_token = Some(refresh.to_string());
        }
    }
    let expires_in = value
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3600);
    record.expires_at = Some(now_ms() + expires_in * 1000);
    if record.account_label.trim().is_empty() {
        let fallback_prefix = if record.provider.eq_ignore_ascii_case("openai")
            || record.provider.eq_ignore_ascii_case("chatgpt")
        {
            "ChatGPT account"
        } else if record.provider.eq_ignore_ascii_case("google") {
            "Google account"
        } else {
            "Account"
        };
        if let Some(label) = value
            .get("id_token")
            .and_then(|v| v.as_str())
            .and_then(|token| decode_jwt_email(token, fallback_prefix))
        {
            record.account_label = label;
        }
    }
    Ok(())
}

async fn refresh_record_async(reference: &str, record: &StoredOAuth) -> Result<StoredOAuth, String> {
    let token_endpoint = record
        .token_endpoint
        .clone()
        .unwrap_or_else(|| GOOGLE_TOKEN_URL.to_string());
    let form = refresh_form(record)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("OAuth refresh failed: {e}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("OAuth refresh rejected ({})", status.as_u16()));
    }
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "OAuth refresh returned invalid JSON".to_string())?;
    let mut updated = record.clone();
    apply_refresh_response(&mut updated, &value)?;
    let stored = serde_json::to_string(&updated).map_err(|e| e.to_string())?;
    store_keychain(reference, &stored)?;
    Ok(updated)
}

fn refresh_record_blocking(reference: &str, record: &StoredOAuth) -> Result<StoredOAuth, String> {
    let token_endpoint = record
        .token_endpoint
        .clone()
        .unwrap_or_else(|| GOOGLE_TOKEN_URL.to_string());
    let form = refresh_form(record)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .post(token_endpoint)
        .form(&form)
        .send()
        .map_err(|e| format!("OAuth refresh failed: {e}"))?;
    let status = response.status();
    let body = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!("OAuth refresh rejected ({})", status.as_u16()));
    }
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "OAuth refresh returned invalid JSON".to_string())?;
    let mut updated = record.clone();
    apply_refresh_response(&mut updated, &value)?;
    let stored = serde_json::to_string(&updated).map_err(|e| e.to_string())?;
    store_keychain(reference, &stored)?;
    Ok(updated)
}

/// Resolves a keychain reference to a bearer token. Plain legacy credentials
/// are returned as-is; OAuth records refresh automatically near expiry.
pub fn resolve_credential_sync(reference: &str) -> Result<String, String> {
    let raw = keychain_value(reference)?;
    let Some(record) = parse_oauth_record(&raw) else {
        return Ok(raw);
    };
    if !needs_refresh(&record, now_ms()) {
        return Ok(record.access_token);
    }
    // A separate thread keeps reqwest::blocking off any Tokio worker runtime.
    let reference_owned = reference.to_string();
    let handle = std::thread::spawn(move || {
        let refreshed = refresh_record_blocking(&reference_owned, &record)?;
        Ok::<String, String>(refreshed.access_token)
    });
    match handle.join() {
        Ok(result) => result,
        Err(_) => Err("OAuth refresh failed".into()),
    }
}

pub async fn resolve_credential_async(reference: &str) -> Result<String, String> {
    let raw = keychain_value(reference)?;
    let Some(record) = parse_oauth_record(&raw) else {
        return Ok(raw);
    };
    if !needs_refresh(&record, now_ms()) {
        return Ok(record.access_token);
    }
    let lock = REFRESH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
    let _guard = lock.lock().await;
    // Re-read after waiting: another request may have refreshed already.
    let raw = keychain_value(reference)?;
    let Some(record) = parse_oauth_record(&raw) else {
        return Ok(raw);
    };
    if !needs_refresh(&record, now_ms()) {
        return Ok(record.access_token);
    }
    let refreshed = refresh_record_async(reference, &record).await?;
    Ok(refreshed.access_token)
}

/// Forces a token refresh using the stored refresh token + token endpoint +
/// client id, rotates the keychain record (including any newly issued rolling
/// refresh token), and returns the fresh access token. Used after a provider
/// rejects an otherwise unexpired bearer token with HTTP 401.
pub async fn force_refresh_credential_async(reference: &str) -> Result<String, String> {
    let lock = REFRESH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
    let _guard = lock.lock().await;
    let raw = keychain_value(reference)?;
    let Some(record) = parse_oauth_record(&raw) else {
        return Err("OAUTH_FAILED: Stored credential cannot be refreshed.".into());
    };
    let refreshed = refresh_record_async(reference, &record).await?;
    Ok(refreshed.access_token)
}

// ---------------------------------------------------------------------------
// Provider catalog + probes
// ---------------------------------------------------------------------------

const GOOGLE_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";

pub(crate) fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "openrouter" => Some("https://openrouter.ai/api/v1"),
        "kilo" | "kilocode" => Some(KILO_DEFAULT_BASE),
        "google" => Some(GOOGLE_DEFAULT_BASE),
        "openai" => Some("https://api.openai.com/v1"),
        "anthropic" => Some("https://api.anthropic.com/v1"),
        "deepseek" => Some("https://api.deepseek.com/v1"),
        "ollama" => Some("http://127.0.0.1:11434/v1"),
        "lmstudio" => Some("http://127.0.0.1:1234/v1"),
        "omniroute" => Some("http://localhost:20128/v1"),
        crate::local_llm::PROVIDER_ID => Some(crate::local_llm::SENTINEL_BASE_URL),
        _ => None,
    }
}

pub(crate) fn provider_is_keyless(provider: &str) -> bool {
    matches!(
        provider,
        "ollama" | "lmstudio" | "omniroute" | "pollinations" | crate::local_llm::PROVIDER_ID
    )
}

/// Verified live OpenRouter free models first, then paid favorites. Entries
/// are `(id, label, supports_vision, supports_tools)`.
const OPENROUTER_FREE_CATALOG: &[(&str, &str, bool, bool)] = &[
    ("openrouter/free", "Auto Free Router (Recommended)", true, true),
    (
        "nvidia/nemotron-3.5-super-vl:free",
        "NVIDIA Nemotron 3.5 Super VL (Free)",
        true,
        true,
    ),
    (
        "nvidia/nemotron-3.5-lightning:free",
        "NVIDIA Nemotron 3.5 Lightning (Free)",
        false,
        true,
    ),
    (
        "nvidia/nemotron-3-ultra-550b-a55b:free",
        "NVIDIA Nemotron 3 Ultra 550B (Free)",
        false,
        true,
    ),
    (
        "google/gemma-4-31b-it:free",
        "Google Gemma 4 31B (Free)",
        true,
        true,
    ),
    (
        "google/gemma-4-26b-a4b-it:free",
        "Google Gemma 4 26B A4B (Free)",
        true,
        true,
    ),
    ("z-ai/glm-5.3:free", "Z.ai GLM 5.3 (Free)", false, true),
    ("~z-ai/glm-latest:free", "Z.ai GLM Latest (Free)", false, true),
];

const OPENROUTER_PAID_CATALOG: &[(&str, &str, bool, bool)] = &[
    ("openai/gpt-5.4", "GPT-5.4", true, true),
    ("anthropic/claude-sonnet-4-5", "Claude Sonnet 4.5", true, true),
    ("google/gemini-2.5-flash", "Gemini 2.5 Flash", true, true),
    ("deepseek/deepseek-chat", "DeepSeek Chat", false, true),
];

/// Kilo AI Gateway free models, with the auto-free router always pinned first.
const KILO_FREE_CATALOG: &[(&str, &str, bool, bool)] = &[
    ("kilo-auto/free", "Auto Free", true, true),
    (
        "nvidia/nemotron-3.5-super-vl:free",
        "Nemotron 3.5 Super VL",
        true,
        true,
    ),
    (
        "nvidia/nemotron-3.5-lightning:free",
        "Nemotron 3.5 Lightning",
        false,
        true,
    ),
    (
        "google/gemma-4-31b-it:free",
        "Gemma 4 31B",
        true,
        true,
    ),
    ("z-ai/glm-5.3:free", "GLM 5.3", false, true),
    (
        "upstage/solar-mini-4-5-free",
        "Solar Mini 4.5",
        false,
        true,
    ),
];

fn catalog_models(entries: &[(&str, &str, bool, bool)]) -> Vec<ModelInfo> {
    entries
        .iter()
        .map(|(id, label, vision, tools)| ModelInfo {
            id: (*id).into(),
            label: (*label).into(),
            supports_vision: *vision,
            supports_tools: *tools,
        })
        .collect()
}

pub(crate) fn curated_models(provider: &str) -> Vec<ModelInfo> {
    let entries: &[(&str, &str, bool, bool)] = match provider {
        "google" => &[
            ("gemini-3.8-flash", "Gemini 3.8 Flash", true, true),
            ("gemini-2.5-flash", "Gemini 2.5 Flash", true, true),
            ("gemini-2.5-pro", "Gemini 2.5 Pro", true, true),
            ("gemma-4-31b-it", "Gemma 4 31B IT", true, true),
            ("gemma-3-27b-it", "Gemma 3 27B IT", true, true),
        ],
        "openrouter" => {
            let mut models = catalog_models(OPENROUTER_FREE_CATALOG);
            models.extend(catalog_models(OPENROUTER_PAID_CATALOG));
            return models;
        }
        "kilo" | "kilocode" => return catalog_models(KILO_FREE_CATALOG),
        "openai" => &[
            ("gpt-5.4-mini", "GPT-5.4 mini", true, true),
            ("gpt-5.4", "GPT-5.4", true, true),
            ("gpt-4.1", "GPT-4.1", true, true),
            ("o4-mini", "o4-mini", false, true),
            ("gpt-4o", "GPT-4o", true, true),
        ],
        "anthropic" => &[
            ("claude-3-5-sonnet-latest", "Claude 3.5 Sonnet", true, true),
            ("claude-3-5-haiku-latest", "Claude 3.5 Haiku", true, true),
            ("claude-sonnet-4-20250514", "Claude Sonnet 4", true, true),
        ],
        "deepseek" => &[("deepseek-chat", "DeepSeek Chat", false, true)],
        "ollama" => &[("qwen3.5:4b", "Qwen 3.5 4B (Ollama)", true, true)],
        crate::local_llm::PROVIDER_ID => return crate::local_llm::tier_spec_models(),
        _ => &[],
    };
    catalog_models(entries)
}

/// Orders Kilo AI Gateway models with the verified free catalog first and
/// `kilo-auto/free` pinned as `models[0]`, then remaining live entries.
fn order_kilo_models(models: Vec<ModelInfo>, curated: &[ModelInfo]) -> Vec<ModelInfo> {
    let mut live = models;
    let mut ordered = Vec::with_capacity(live.len() + curated.len());
    for curated_model in curated {
        if let Some(position) = live.iter().position(|model| model.id == curated_model.id) {
            let model = live.remove(position);
            if !ordered.iter().any(|existing: &ModelInfo| existing.id == model.id) {
                ordered.push(model);
            }
        } else if !ordered
            .iter()
            .any(|existing: &ModelInfo| existing.id == curated_model.id)
        {
            ordered.push(curated_model.clone());
        }
    }
    for model in live {
        if !ordered.iter().any(|existing| existing.id == model.id) {
            ordered.push(model);
        }
    }
    ordered
}

/// Orders OpenRouter models so `openrouter/free` and every `:free` model lead
/// (curated free order first, then live extras), ahead of paid models.
fn order_openrouter_models(models: Vec<ModelInfo>, curated: &[ModelInfo]) -> Vec<ModelInfo> {
    let is_free = |id: &str| id == "openrouter/free" || id.ends_with(":free");
    let mut free = Vec::new();
    let mut paid = Vec::new();
    for model in models {
        if is_free(&model.id) {
            free.push(model);
        } else {
            paid.push(model);
        }
    }
    let mut ordered_free = Vec::with_capacity(free.len());
    for curated_model in curated.iter().filter(|model| is_free(&model.id)) {
        if let Some(position) = free.iter().position(|model| model.id == curated_model.id) {
            ordered_free.push(free.remove(position));
        }
    }
    ordered_free.extend(free);
    ordered_free.extend(paid);
    ordered_free
}

fn model_capabilities(id: &str) -> (bool, bool) {
    let lower = id.to_lowercase();
    let non_chat = ["embed", "whisper", "tts", "audio", "moderation", "rerank", "dall-e", "imagen"]
        .iter()
        .any(|needle| lower.contains(needle));
    if non_chat {
        return (false, false);
    }
    let vision = ["gemini", "gemma", "gpt-4o", "gpt-4.1", "gpt-4-turbo", "gpt-4-vision", "claude", "llava", "pixtral", "qwen-vl", "qwen2-vl", "qwen2.5-vl", "qwen3-vl"]
        .iter()
        .any(|needle| lower.contains(needle));
    let tools = ["gemini", "gemma", "gpt-", "claude", "llama", "qwen", "deepseek", "mistral", "glm", "kimi", "grok", "o3", "o4"]
        .iter()
        .any(|needle| lower.contains(needle));
    (vision, tools)
}

fn model_info_from_parts(id: String, label: Option<String>, vision: Option<bool>, tools: Option<bool>) -> Option<ModelInfo> {
    let id = id.trim().trim_start_matches("models/").to_string();
    if id.is_empty() {
        return None;
    }
    let (auto_vision, auto_tools) = model_capabilities(&id);
    Some(ModelInfo {
        label: label
            .map(|label| label.trim().to_string())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| id.clone()),
        supports_vision: vision.unwrap_or(auto_vision),
        supports_tools: tools.unwrap_or(auto_tools),
        id,
    })
}

fn push_unique_model(out: &mut Vec<ModelInfo>, info: ModelInfo) {
    if !out.iter().any(|existing| existing.id == info.id) {
        out.push(info);
    }
}

fn parse_models_response_with_out(provider: &str, value: &serde_json::Value, out: &mut Vec<ModelInfo>) {
    let from_entry = |entry: &serde_json::Value, out: &mut Vec<ModelInfo>| {
        if let Some(id) = entry.as_str() {
            if let Some(info) = model_info_from_parts(id.to_string(), None, None, None) {
                push_unique_model(out, info);
            }
            return;
        }
        let Some(object) = entry.as_object() else {
            return;
        };
        let id = object
            .get("id")
            .or_else(|| object.get("name"))
            .or_else(|| object.get("model"))
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let label = object
            .get("display_name")
            .or_else(|| object.get("displayName"))
            .or_else(|| object.get("label"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let capabilities = object.get("capabilities").and_then(|value| value.as_object());
        let vision = capabilities.and_then(|caps| {
            caps.get("vision")
                .or_else(|| caps.get("supportsVision"))
                .and_then(|value| value.as_bool())
        }).or_else(|| {
            object
                .get("architecture")
                .and_then(|architecture| architecture.get("input_modalities"))
                .and_then(|modalities| modalities.as_array())
                .map(|modalities| {
                    modalities
                        .iter()
                        .filter_map(|value| value.as_str())
                        .any(|value| value == "image")
                })
        });
        let tools = capabilities.and_then(|caps| {
            caps.get("tools")
                .or_else(|| caps.get("supportsTools"))
                .or_else(|| caps.get("function_calling"))
                .and_then(|value| value.as_bool())
        }).or_else(|| {
            object
                .get("supportedGenerationMethods")
                .and_then(|value| value.as_array())
                .map(|methods| {
                    methods
                        .iter()
                        .filter_map(|value| value.as_str())
                        .any(|method| method == "generateContent" || method == "streamGenerateContent")
                })
        });
        if let Some(info) = model_info_from_parts(id.to_string(), label, vision, tools) {
            push_unique_model(out, info);
        }
        let _ = provider;
    };
    for key in ["data", "models"] {
        if let Some(array) = value.get(key).and_then(|value| value.as_array()) {
            for entry in array {
                from_entry(entry, out);
            }
            if !out.is_empty() {
                return;
            }
        }
    }
    if let Some(array) = value.as_array() {
        for entry in array {
            from_entry(entry, out);
        }
    }
}

fn parse_models_response(provider: &str, value: &serde_json::Value) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    parse_models_response_with_out(provider, value, &mut out);
    out
}

fn merge_models(live: Vec<ModelInfo>, curated: Vec<ModelInfo>) -> Vec<ModelInfo> {
    let mut out = live;
    for model in curated {
        if !out.iter().any(|existing| existing.id == model.id) {
            out.push(model);
        }
    }
    out
}

fn provider_http_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|e| format!("PROVIDER_ERROR: {e}"))
}

async fn resolve_credential_for_request(
    provider: &str,
    api_key: Option<&str>,
    credential_ref: Option<&str>,
    auth_mode: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(Some(key.to_string()));
    }
    if let Some(reference) = credential_ref.map(str::trim).filter(|reference| !reference.is_empty()) {
        let key = resolve_credential_async(reference).await.map_err(|_| {
            "KEYCHAIN_ERROR: Credential unavailable; unlock the system keychain or reconnect the provider."
                .to_string()
        })?;
        if key.trim().is_empty() {
            return Err("MISSING_CREDENTIAL: The stored credential is empty.".into());
        }
        return Ok(Some(key));
    }
    if auth_mode == Some("oauth") {
        return Err(format!(
            "MISSING_CREDENTIAL: Connect {provider} with OAuth or provide an API key."
        ));
    }
    if auth_mode == Some("none") || provider_is_keyless(provider) {
        return Ok(None);
    }
    Err(format!(
        "MISSING_CREDENTIAL: Provide an API key or connect OAuth for {provider}."
    ))
}

fn openai_oauth_refresh_reference<'a>(
    provider: &str,
    auth_mode: Option<&str>,
    credential_ref: Option<&'a str>,
) -> Option<&'a str> {
    if !provider.eq_ignore_ascii_case("openai") {
        return None;
    }
    if !auth_mode.is_some_and(|mode| mode.trim().eq_ignore_ascii_case("oauth")) {
        return None;
    }
    credential_ref
        .map(str::trim)
        .filter(|reference| !reference.is_empty())
}

async fn fetch_live_models_for_request(
    provider: &str,
    base: &str,
    key: &mut Option<String>,
    openai_oauth_ref: Option<&str>,
) -> Result<(Vec<ModelInfo>, Option<String>), (Option<u16>, String)> {
    let mut result = fetch_live_models(provider, base, key.as_deref()).await;
    if let (Err((Some(401), _)), Some(reference)) = (&result, openai_oauth_ref) {
        if let Ok(refreshed) = force_refresh_credential_async(reference).await {
            *key = Some(refreshed);
            result = fetch_live_models(provider, base, key.as_deref()).await;
        }
    }
    result
}

fn apply_provider_auth(
    mut request: reqwest::RequestBuilder,
    provider: &str,
    key: Option<&str>,
) -> reqwest::RequestBuilder {
    if let Some(key) = key {
        if provider == "anthropic" {
            request = request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        } else if provider == "google" {
            request = request.bearer_auth(key);
            if key.starts_with("AIza") || key.starts_with("AQ.") {
                request = request.header("x-goog-api-key", key);
            }
        } else {
            request = request.bearer_auth(key);
        }
    }
    request
}

fn models_url(provider: &str, base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if provider == "ollama" && trimmed.ends_with(":11434") {
        return format!("{trimmed}/api/tags");
    }
    format!("{trimmed}/models")
}

async fn fetch_live_models(
    provider: &str,
    base: &str,
    key: Option<&str>,
) -> Result<(Vec<ModelInfo>, Option<String>), (Option<u16>, String)> {
    let client = provider_http_client(15_000).map_err(|e| (None, e))?;
    if provider == "ollama" && base.trim_end_matches('/').ends_with(":11434") {
        let url = models_url(provider, base);
        let request = crate::knowledge::models::apply_provider_attribution_headers(
            apply_provider_auth(client.get(&url), provider, key),
            provider,
            &url,
        );
        let response = request
            .send()
            .await
            .map_err(|e| (None, format!("Could not reach {provider}: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err((Some(status.as_u16()), format!("HTTP {}", status.as_u16())));
        }
        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|e| (Some(status.as_u16()), format!("Invalid response: {e}")))?;
        let models: Vec<ModelInfo> = value["models"]
            .as_array()
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| {
                        let id = model
                            .get("name")
                            .or_else(|| model.get("model"))
                            .and_then(|v| v.as_str())?;
                        model_info_from_parts(id.to_string(), None, None, None)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let detected = models.first().map(|m| m.id.clone());
        return Ok((models, detected));
    }
    let url = models_url(provider, base);
    let request = crate::knowledge::models::apply_provider_attribution_headers(
        apply_provider_auth(client.get(&url), provider, key),
        provider,
        &url,
    );
    let response = request
        .send()
        .await
        .map_err(|e| (None, format!("Could not reach {provider}: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err((Some(status.as_u16()), format!("HTTP {}", status.as_u16())));
    }
    let value: serde_json::Value = response
        .json()
        .await
        .map_err(|e| (Some(status.as_u16()), format!("Invalid response: {e}")))?;
    let models = parse_models_response(provider, &value);
    let detected = models.first().map(|m| m.id.clone());
    Ok((models, detected))
}

async fn minimal_completion_probe(
    provider: &str,
    base: &str,
    key: Option<&str>,
    model: &str,
) -> Result<(), String> {
    let client = provider_http_client(15_000)?;
    let trimmed = base.trim_end_matches('/');
    if provider == "anthropic" {
        let url = if trimmed.ends_with("/v1") {
            format!("{trimmed}/messages")
        } else {
            format!("{trimmed}/v1/messages")
        };
        let request = crate::knowledge::models::apply_provider_attribution_headers(
            apply_provider_auth(client.post(&url), provider, key),
            provider,
            &url,
        )
        .json(&serde_json::json!({
            "model": model,
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "ping"}]
        }));
        let response = request.send().await.map_err(|e| format!("Could not reach {provider}: {e}"))?;
        if response.status().is_success() {
            return Ok(());
        }
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let url = format!("{trimmed}/chat/completions");
    let request = crate::knowledge::models::apply_provider_attribution_headers(
        apply_provider_auth(client.post(&url), provider, key),
        provider,
        &url,
    )
    .json(&serde_json::json!({
        "model": model,
        "max_tokens": 1,
        "stream": false,
        "messages": [{"role": "user", "content": "ping"}]
    }));
    let response = request.send().await.map_err(|e| format!("Could not reach {provider}: {e}"))?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status().as_u16()))
    }
}

fn local_provider_models(app: Option<&tauri::AppHandle>) -> Vec<ModelInfo> {
    match app {
        Some(app) => crate::local_llm::installed_tier_models(app),
        None => crate::local_llm::tier_spec_models(),
    }
}

fn local_health_url(endpoint_url: &str) -> String {
    let trimmed = endpoint_url.trim_end_matches('/');
    match trimmed.strip_suffix("/v1") {
        Some(root) => format!("{root}/health"),
        None => format!("{trimmed}/health"),
    }
}

async fn test_prism_local(
    app: &tauri::AppHandle,
    request: &ProviderTestRequest,
) -> Result<ProviderTestResult, String> {
    let requested = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let (endpoint, model_id) = crate::local_llm::ensure_started_for_tier(app, requested).await?;
    let detected_model = requested.unwrap_or(&model_id).to_string();
    let started = Instant::now();
    let client = provider_http_client(5_000)?;
    let health_url = local_health_url(&endpoint);
    match client.get(&health_url).send().await {
        Ok(response) if response.status().is_success() => Ok(ProviderTestResult {
            ok: true,
            latency_ms: started.elapsed().as_millis() as u64,
            detected_model: Some(detected_model),
            error: None,
        }),
        Ok(response) => Ok(ProviderTestResult {
            ok: false,
            latency_ms: started.elapsed().as_millis() as u64,
            detected_model: Some(detected_model),
            error: Some(format!(
                "Local model health check failed (HTTP {}).",
                response.status().as_u16()
            )),
        }),
        Err(error) => Ok(ProviderTestResult {
            ok: false,
            latency_ms: started.elapsed().as_millis() as u64,
            detected_model: Some(detected_model),
            error: Some(format!("Could not reach the local model server: {error}")),
        }),
    }
}

#[tauri::command]
pub async fn provider_test_connection(
    app: tauri::AppHandle,
    request: ProviderTestRequest,
) -> Result<ProviderTestResult, String> {
    let provider = request.provider.trim().to_lowercase();
    if provider.is_empty() {
        return Err("INVALID_INPUT: A provider is required.".into());
    }
    if provider == crate::local_llm::PROVIDER_ID {
        return test_prism_local(&app, &request).await;
    }
    let base = request
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
        .or_else(|| default_base_url(&provider).map(str::to_string))
        .ok_or_else(|| format!("UNSUPPORTED_PROVIDER: No endpoint is known for {provider}; enter a base URL."))?;
    if reqwest::Url::parse(&base).is_err() {
        return Err("INVALID_INPUT: The base URL is not a valid URL.".into());
    }
    let mut key = resolve_credential_for_request(
        &provider,
        request.api_key.as_deref(),
        request.credential_ref.as_deref(),
        request.auth_mode.as_deref(),
    )
    .await?;
    let openai_oauth_ref = openai_oauth_refresh_reference(
        &provider,
        request.auth_mode.as_deref(),
        request.credential_ref.as_deref(),
    );
    let started = Instant::now();
    let result = fetch_live_models_for_request(&provider, &base, &mut key, openai_oauth_ref).await;
    match result {
        Ok((models, detected)) => Ok(ProviderTestResult {
            ok: true,
            latency_ms: started.elapsed().as_millis() as u64,
            detected_model: request
                .model
                .filter(|model| !model.trim().is_empty())
                .or(detected)
                .or_else(|| models.first().map(|model| model.id.clone())),
            error: None,
        }),
        Err((status, detail)) => {
            if matches!(status, Some(404) | Some(405)) {
                if let Some(model) = request.model.as_deref().filter(|model| !model.trim().is_empty()) {
                    match minimal_completion_probe(&provider, &base, key.as_deref(), model).await {
                        Ok(()) => {
                            return Ok(ProviderTestResult {
                                ok: true,
                                latency_ms: started.elapsed().as_millis() as u64,
                                detected_model: Some(model.to_string()),
                                error: None,
                            })
                        }
                        Err(probe_error) => {
                            return Ok(ProviderTestResult {
                                ok: false,
                                latency_ms: started.elapsed().as_millis() as u64,
                                detected_model: None,
                                error: Some(format!(
                                    "Provider endpoint check failed ({detail}); model probe failed: {probe_error}"
                                )),
                            })
                        }
                    }
                }
            }
            Ok(ProviderTestResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                detected_model: None,
                error: Some(match status {
                    Some(401) | Some(403) => format!("Authentication failed ({detail}). Check the API key or sign in again."),
                    Some(_) => format!("Provider returned {detail}."),
                    None => detail,
                }),
            })
        }
    }
}

#[tauri::command]
pub async fn provider_list_models(
    app: tauri::AppHandle,
    request: ProviderListModelsRequest,
) -> Result<ProviderModelsResponse, String> {
    let provider = request.provider.trim().to_lowercase();
    if provider.is_empty() {
        return Err("INVALID_INPUT: A provider is required.".into());
    }
    if provider == crate::local_llm::PROVIDER_ID {
        return Ok(ProviderModelsResponse {
            models: local_provider_models(Some(&app)),
        });
    }
    let base = request
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .map(str::to_string)
        .or_else(|| default_base_url(&provider).map(str::to_string))
        .ok_or_else(|| format!("UNSUPPORTED_PROVIDER: No endpoint is known for {provider}; enter a base URL."))?;
    if reqwest::Url::parse(&base).is_err() {
        return Err("INVALID_INPUT: The base URL is not a valid URL.".into());
    }
    let mut key = resolve_credential_for_request(
        &provider,
        request.api_key.as_deref(),
        request.credential_ref.as_deref(),
        request.auth_mode.as_deref(),
    )
    .await?;
    let openai_oauth_ref = openai_oauth_refresh_reference(
        &provider,
        request.auth_mode.as_deref(),
        request.credential_ref.as_deref(),
    );
    let curated = curated_models(&provider);
    match fetch_live_models_for_request(&provider, &base, &mut key, openai_oauth_ref).await {
        Ok((live, _)) => Ok(ProviderModelsResponse {
            models: if provider == "openrouter" {
                order_openrouter_models(merge_models(live, curated.clone()), &curated)
            } else if provider == "kilo" || provider == "kilocode" {
                order_kilo_models(merge_models(live, curated.clone()), &curated)
            } else {
                merge_models(live, curated)
            },
        }),
        Err((Some(404), _)) | Err((Some(405), _)) | Err((Some(501), _)) => {
            Ok(ProviderModelsResponse { models: curated })
        }
        Err((Some(status), detail)) if status == 401 || status == 403 => Err(format!(
            "PROVIDER_ERROR: Authentication failed ({detail})."
        )),
        Err((_, _)) if provider == "openrouter" || provider == "kilo" || provider == "kilocode" => {
            // The verified curated catalog still populates the picker when the
            // live /models endpoint is unavailable or rate limited.
            Ok(ProviderModelsResponse { models: curated })
        }
        Err((_, detail)) => Err(format!("PROVIDER_ERROR: {detail}")),
    }
}

async fn probe_ollama() -> DetectedLocalProvider {
    let base_url = "http://127.0.0.1:11434".to_string();
    let client = match provider_http_client(800) {
        Ok(client) => client,
        Err(_) => {
            return DetectedLocalProvider {
                id: "ollama".into(),
                base_url,
                models: Vec::new(),
                available: false,
            }
        }
    };
    let response = client.get("http://127.0.0.1:11434/api/tags").send().await;
    match response {
        Ok(response) if response.status().is_success() => {
            let models = response
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|value| {
                    value.get("models").and_then(|models| models.as_array()).map(|models| {
                        models
                            .iter()
                            .filter_map(|model| {
                                model
                                    .get("name")
                                    .or_else(|| model.get("model"))
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .unwrap_or_default();
            DetectedLocalProvider {
                id: "ollama".into(),
                base_url,
                models,
                available: true,
            }
        }
        _ => DetectedLocalProvider {
            id: "ollama".into(),
            base_url,
            models: Vec::new(),
            available: false,
        },
    }
}

async fn probe_lmstudio() -> DetectedLocalProvider {
    let base_url = "http://127.0.0.1:1234/v1".to_string();
    let client = match provider_http_client(800) {
        Ok(client) => client,
        Err(_) => {
            return DetectedLocalProvider {
                id: "lmstudio".into(),
                base_url,
                models: Vec::new(),
                available: false,
            }
        }
    };
    let response = client.get("http://127.0.0.1:1234/v1/models").send().await;
    match response {
        Ok(response) if response.status().is_success() => {
            let models = response
                .json::<serde_json::Value>()
                .await
                .ok()
                .map(|value| parse_models_response("lmstudio", &value))
                .unwrap_or_default()
                .into_iter()
                .map(|model| model.id)
                .collect::<Vec<_>>();
            DetectedLocalProvider {
                id: "lmstudio".into(),
                base_url,
                models,
                available: true,
            }
        }
        _ => DetectedLocalProvider {
            id: "lmstudio".into(),
            base_url,
            models: Vec::new(),
            available: false,
        },
    }
}

#[tauri::command]
pub async fn detect_local_providers() -> Result<DetectLocalProvidersResponse, String> {
    let (ollama, lmstudio) = tokio::join!(probe_ollama(), probe_lmstudio());
    Ok(DetectLocalProvidersResponse {
        providers: vec![ollama, lmstudio],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_verifiers_are_valid_and_unique() {
        let a = generate_code_verifier();
        let b = generate_code_verifier();
        assert_ne!(a, b);
        assert!((43..=128).contains(&a.len()));
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~')));
        assert_eq!(code_challenge_s256(&a).len(), 43);
    }

    #[test]
    fn state_validation_rejects_mismatch_and_empty_expected() {
        assert!(validate_state("state-1", "state-1"));
        assert!(!validate_state("state-1", "state-2"));
        assert!(!validate_state("", ""));
        assert!(!validate_state("state-1", ""));
    }

    #[test]
    fn callback_query_parsing_decodes_values() {
        assert_eq!(
            query_param("code=abc%2F123&state=s1", "code").as_deref(),
            Some("abc/123")
        );
        assert_eq!(query_param("state=s1", "state").as_deref(), Some("s1"));
        assert_eq!(query_param("state=s1", "code"), None);
        assert!(parse_callback_target("/favicon.ico").is_none());
        assert_eq!(
            parse_callback_target("/callback?code=x").map(|(path, _)| path),
            Some("/callback")
        );
    }

    #[test]
    fn default_endpoints_cover_hosted_and_local_providers() {
        assert_eq!(default_base_url("google"), Some(GOOGLE_DEFAULT_BASE));
        assert_eq!(default_base_url("ollama"), Some("http://127.0.0.1:11434/v1"));
        assert_eq!(default_base_url("lmstudio"), Some("http://127.0.0.1:1234/v1"));
        assert_eq!(
            default_base_url(crate::local_llm::PROVIDER_ID),
            Some(crate::local_llm::SENTINEL_BASE_URL)
        );
        assert_eq!(default_base_url("unknown-provider"), None);
        assert!(provider_is_keyless("ollama"));
        assert!(provider_is_keyless(crate::local_llm::PROVIDER_ID));
        assert!(!provider_is_keyless("openrouter"));
    }

    #[test]
    fn google_catalog_includes_gemma_and_merges_live_models() {
        let curated = curated_models("google");
        assert!(curated.iter().any(|model| model.id == "gemma-4-31b-it"));
        let live = vec![
            ModelInfo {
                id: "gemini-2.5-flash".into(),
                label: "Live Flash".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "gemini-2.5-pro".into(),
                label: "Live Pro".into(),
                supports_vision: true,
                supports_tools: true,
            },
        ];
        let merged = merge_models(live, curated);
        assert_eq!(merged[0].label, "Live Flash");
        assert!(merged.iter().any(|model| model.id == "gemma-4-31b-it"));
        assert_eq!(
            merged.iter().filter(|model| model.id == "gemini-2.5-flash").count(),
            1
        );
    }

    #[test]
    fn parses_openai_google_and_ollama_model_lists() {
        let openai = serde_json::json!({
            "data": [
                {"id": "gpt-4o-mini", "object": "model"},
                {"id": "text-embedding-3-small", "object": "model"}
            ]
        });
        let models = parse_models_response("openai", &openai);
        assert_eq!(models[0].id, "gpt-4o-mini");
        assert!(models[0].supports_vision);
        assert!(models[0].supports_tools);
        assert!(!models[1].supports_tools);

        let google = serde_json::json!({
            "models": [{
                "name": "models/gemini-2.5-flash",
                "displayName": "Gemini 2.5 Flash",
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"]
            }]
        });
        let models = parse_models_response("google", &google);
        assert_eq!(models[0].id, "gemini-2.5-flash");
        assert_eq!(models[0].label, "Gemini 2.5 Flash");
        assert!(models[0].supports_tools);

        let ollama = serde_json::json!({
            "models": [{"name": "qwen3.5:4b", "model": "qwen3.5:4b"}]
        });
        let models = parse_models_response("ollama", &ollama);
        assert_eq!(models[0].id, "qwen3.5:4b");
    }

    #[test]
    fn oauth_records_round_trip_and_refresh_detection() {
        let record = StoredOAuth {
            provider: "google".into(),
            access_token: "access".into(),
            refresh_token: Some("refresh".into()),
            expires_at: Some(100_000),
            account_label: "user@example.com".into(),
            client_id: Some("client".into()),
            client_secret: None,
            token_endpoint: Some(GOOGLE_TOKEN_URL.into()),
        };
        let raw = serde_json::to_string(&record).unwrap();
        let parsed = parse_oauth_record(&raw).unwrap();
        assert_eq!(parsed.access_token, "access");
        assert!(needs_refresh(&parsed, 50_000));
        assert!(!needs_refresh(&parsed, 10_000));
        let mut static_key = record.clone();
        static_key.expires_at = None;
        assert!(!needs_refresh(&static_key, 200_000));
        // Plain API-key strings stored by the legacy migration path stay plain.
        assert!(parse_oauth_record("sk-plain-key").is_none());
    }

    #[test]
    fn refresh_response_updates_access_token_and_expiry() {
        let mut record = StoredOAuth {
            provider: "google".into(),
            access_token: "old".into(),
            refresh_token: Some("refresh".into()),
            expires_at: Some(1),
            account_label: String::new(),
            client_id: Some("client".into()),
            client_secret: None,
            token_endpoint: Some(GOOGLE_TOKEN_URL.into()),
        };
        let response = serde_json::json!({
            "access_token": "new-token",
            "expires_in": 3600,
            "refresh_token": "rotated"
        });
        apply_refresh_response(&mut record, &response).unwrap();
        assert_eq!(record.access_token, "new-token");
        assert_eq!(record.refresh_token.as_deref(), Some("rotated"));
        assert!(record.expires_at.unwrap() > now_ms());
    }

    #[test]
    fn windows_browser_launch_is_shell_free_and_preserves_oauth_query() {
        let url = "https://openrouter.ai/auth?callback_url=http%3A%2F%2F127.0.0.1%3A51234%2Fcallback&code_challenge=abc_DEF-123&code_challenge_method=S256&state=s1";
        let args = windows_browser_args(url);
        assert_eq!(args[0], "url.dll,FileProtocolHandler");
        assert_eq!(args[1], url);
        let joined = args.join(" ");
        assert!(!joined.to_lowercase().contains("cmd"), "must not shell out: {joined}");
        assert!(!joined.contains("/C"), "must not use cmd /C: {joined}");
        assert!(!joined.contains("\\\""), "must not escape query quotes: {joined}");
        assert!(args[1].contains("&code_challenge="));
        assert!(args[1].contains("&code_challenge_method=S256"));
        assert!(args[1].contains("%3A%2F%2F"), "percent escapes must survive");
    }

    #[test]
    fn browser_url_validation_only_allows_https_or_loopback_http() {
        assert!(allowed_browser_url("https://openrouter.ai/auth?a=1&b=2"));
        assert!(allowed_browser_url("https://accounts.google.com/o/oauth2/v2/auth"));
        assert!(allowed_browser_url("http://127.0.0.1:51234/callback?code=x"));
        assert!(!allowed_browser_url("http://example.com/auth"));
        assert!(!allowed_browser_url("http://localhost:51234/callback"));
        assert!(!allowed_browser_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!allowed_browser_url("javascript:alert(1)"));
        assert!(!allowed_browser_url("ms-settings:privacy"));
        assert!(!allowed_browser_url(""));
        assert!(!allowed_browser_url("https://openrouter.ai/auth?x=\"quoted\""));
    }

    #[test]
    fn auth_capabilities_matches_contract_shape() {
        let capabilities = auth_capabilities().unwrap();
        assert!(capabilities.openrouter_oauth_available);
        assert!(!capabilities.google_oauth_available);
        assert_eq!(
            capabilities.google_ai_studio_url,
            "https://aistudio.google.com/apikey"
        );
        let value = serde_json::to_value(&capabilities).unwrap();
        assert_eq!(value["openrouterOauthAvailable"], true);
        assert_eq!(value["googleOauthAvailable"], false);
        assert_eq!(value["googleAiStudioUrl"], "https://aistudio.google.com/apikey");
        assert!(value.get("openrouterOauthAvailable").is_some());
    }

    #[test]
    fn r2_w1_m1_google_oauth_is_deprecated_with_api_key_guidance() {
        let capabilities = auth_capabilities().unwrap();
        assert!(!capabilities.google_oauth_available);
        let message = google_oauth_removed_message();
        assert!(message.starts_with("INVALID_PROVIDER:"));
        assert!(message.contains("Google OAuth"));
        assert!(message.contains("aistudio.google.com/apikey"));
        assert!(message.contains("Gemini API key"));
    }

    #[test]
    fn r2_w1_m1_openrouter_curated_catalog_leads_with_verified_free_models() {
        let curated = curated_models("openrouter");
        let expected_free = [
            ("openrouter/free", "Auto Free Router (Recommended)", true, true),
            (
                "nvidia/nemotron-3.5-super-vl:free",
                "NVIDIA Nemotron 3.5 Super VL (Free)",
                true,
                true,
            ),
            (
                "nvidia/nemotron-3.5-lightning:free",
                "NVIDIA Nemotron 3.5 Lightning (Free)",
                false,
                true,
            ),
            (
                "nvidia/nemotron-3-ultra-550b-a55b:free",
                "NVIDIA Nemotron 3 Ultra 550B (Free)",
                false,
                true,
            ),
            (
                "google/gemma-4-31b-it:free",
                "Google Gemma 4 31B (Free)",
                true,
                true,
            ),
            (
                "google/gemma-4-26b-a4b-it:free",
                "Google Gemma 4 26B A4B (Free)",
                true,
                true,
            ),
            ("z-ai/glm-5.3:free", "Z.ai GLM 5.3 (Free)", false, true),
            ("~z-ai/glm-latest:free", "Z.ai GLM Latest (Free)", false, true),
        ];
        let expected_paid = [
            "openai/gpt-5.4",
            "anthropic/claude-sonnet-4-5",
            "google/gemini-2.5-flash",
            "deepseek/deepseek-chat",
        ];
        assert_eq!(curated.len(), expected_free.len() + expected_paid.len());
        for (index, (id, label, vision, tools)) in expected_free.iter().enumerate() {
            let model = &curated[index];
            assert_eq!(model.id, *id);
            assert_eq!(model.label, *label);
            assert_eq!(model.supports_vision, *vision, "{id} vision");
            assert_eq!(model.supports_tools, *tools, "{id} tools");
        }
        let paid_ids: Vec<&str> = curated[expected_free.len()..]
            .iter()
            .map(|model| model.id.as_str())
            .collect();
        assert_eq!(paid_ids, expected_paid);
    }

    #[test]
    fn r2_w1_m1_openrouter_models_sort_free_ahead_of_paid_after_live_merge() {
        let curated = curated_models("openrouter");
        let live = vec![
            ModelInfo {
                id: "openai/gpt-5.4".into(),
                label: "Live GPT".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "anthropic/claude-sonnet-4-5".into(),
                label: "Live Sonnet".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "z-ai/glm-5.3:free".into(),
                label: "Live GLM".into(),
                supports_vision: false,
                supports_tools: true,
            },
            ModelInfo {
                id: "google/gemma-4-31b-it:free".into(),
                label: "Live Gemma".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "openrouter/free".into(),
                label: "Live Router".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "custom/paid-extra".into(),
                label: "Paid Extra".into(),
                supports_vision: false,
                supports_tools: true,
            },
        ];
        let merged = merge_models(live, curated.clone());
        let ordered = order_openrouter_models(merged, &curated);
        assert_eq!(ordered[0].id, "openrouter/free");
        assert_eq!(ordered[0].label, "Live Router");
        let curated_free_ids: Vec<&str> = curated
            .iter()
            .filter(|model| model.id == "openrouter/free" || model.id.ends_with(":free"))
            .map(|model| model.id.as_str())
            .collect();
        let ordered_free_ids: Vec<&str> = ordered
            .iter()
            .filter(|model| model.id == "openrouter/free" || model.id.ends_with(":free"))
            .map(|model| model.id.as_str())
            .collect();
        assert_eq!(ordered_free_ids, curated_free_ids);
        let first_paid = ordered
            .iter()
            .position(|model| model.id == "custom/paid-extra")
            .unwrap();
        assert!(first_paid >= curated_free_ids.len());
        for paid_id in ["custom/paid-extra", "google/gemini-2.5-flash", "deepseek/deepseek-chat"] {
            let position = ordered.iter().position(|model| model.id == paid_id).unwrap();
            assert!(position >= curated_free_ids.len(), "{paid_id} must trail free models");
        }
        // Live entries win over curated duplicates without duplicates.
        assert_eq!(
            ordered.iter().filter(|model| model.id == "openrouter/free").count(),
            1
        );
    }

    #[test]
    fn r2_w1_m2_prism_local_catalog_and_health_url_helpers() {
        let specs = local_provider_models(None);
        assert_eq!(specs.len(), 3);
        let ids: Vec<&str> = specs.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, vec!["qwen3.5-4b", "qwen3.5-9b", "qwen3.5-35b-a3b"]);
        assert_eq!(specs[1].label, "Qwen 3.5 9B (Local)");
        assert!(specs.iter().all(|model| model.supports_tools));
        assert_eq!(curated_models("prism-local"), specs);
        assert_eq!(
            local_health_url("http://127.0.0.1:11434/v1"),
            "http://127.0.0.1:11434/health"
        );
        assert_eq!(
            local_health_url("http://127.0.0.1:11434/v1/"),
            "http://127.0.0.1:11434/health"
        );
        assert_eq!(
            local_health_url("http://127.0.0.1:11434"),
            "http://127.0.0.1:11434/health"
        );
    }

    #[test]
    fn external_links_are_web_pages_and_email_addresses_only() {
        for url in [
            "https://example.com/a?b=1&c=%20#d",
            "http://localhost:3000/",
            "HTTPS://Example.com",
            "mailto:someone@example.com?subject=Hello%20there",
        ] {
            assert!(external_url(url).is_some(), "{url}");
        }
        assert_eq!(
            external_url("https://example.com/a b").as_deref(),
            Some("https://example.com/a%20b")
        );
        let long = format!("https://example.com/{}", "a".repeat(9000));
        for url in [
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,x",
            "ms-settings:network",
            "search-ms:query=x",
            "\\\\server\\share",
            "C:\\Windows\\notepad.exe",
            "notepad.exe",
            "",
            "https://",
            "https://user:secret@example.com/",
            "https://user@example.com/",
            "https://exa\nmple.com/",
            "https://example.com/\u{0}",
            "mailto:",
            "mailto:?subject=x",
            "mailto:@example.com",
            long.as_str(),
        ] {
            assert!(external_url(url).is_none(), "{url}");
        }
    }

    #[test]
    fn openrouter_pkce_authorize_url_keeps_all_query_parameters() {
        let mut auth_url = reqwest::Url::parse(OPENROUTER_AUTH_URL).unwrap();
        let redirect = "http://127.0.0.1:45678/callback";
        let verifier = generate_code_verifier();
        let challenge = code_challenge_s256(&verifier);
        auth_url
            .query_pairs_mut()
            .append_pair("callback_url", redirect)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        let url = auth_url.to_string();
        assert!(url.starts_with("https://openrouter.ai/auth?"));
        assert!(url.contains("callback_url=http%3A%2F%2F127.0.0.1%3A45678%2Fcallback"));
        assert!(url.contains(&format!("code_challenge={challenge}")));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(allowed_browser_url(&url));
        assert_eq!(OPENROUTER_EXCHANGE_URL, "https://openrouter.ai/api/v1/auth/keys");
    }

    #[test]
    fn kilo_device_code_response_parses_variants_and_clamps_expiry() {
        let parsed = parse_kilo_device_code_response(&serde_json::json!({
            "user_code": "ABCD-1234",
            "verification_url": "https://app.kilo.ai/device?code=ABCD-1234",
            "expires_in": 9999
        }))
        .unwrap();
        assert_eq!(parsed.code, "ABCD-1234");
        assert_eq!(
            parsed.verification_url,
            "https://app.kilo.ai/device?code=ABCD-1234"
        );
        assert_eq!(parsed.expires_in, 300);

        let fallback = parse_kilo_device_code_response(&serde_json::json!({
            "device_code": "DEV-9",
            "expiresIn": 10
        }))
        .unwrap();
        assert_eq!(fallback.code, "DEV-9");
        assert_eq!(fallback.expires_in, 30);
        assert_eq!(
            fallback.verification_url,
            "https://app.kilo.ai/device?code=DEV-9"
        );

        let defaulted = parse_kilo_device_code_response(&serde_json::json!({
            "code": "X Y"
        }))
        .unwrap();
        assert_eq!(defaulted.code, "X Y");
        assert_eq!(defaulted.expires_in, 300);
        assert_eq!(
            defaulted.verification_url,
            "https://app.kilo.ai/device?code=X%20Y"
        );

        let missing = parse_kilo_device_code_response(&serde_json::json!({})).unwrap_err();
        assert!(missing.starts_with("OAUTH_FAILED:"));
    }

    #[test]
    fn kilo_device_poll_handles_pending_approved_denied_and_expired() {
        assert_eq!(
            classify_kilo_poll_response(202, "").unwrap(),
            KiloDevicePoll::Pending
        );
        assert_eq!(
            classify_kilo_poll_response(429, "slow down").unwrap(),
            KiloDevicePoll::Pending
        );
        match classify_kilo_poll_response(
            200,
            r#"{"token":"kilo-token","userEmail":"user@example.com"}"#,
        )
        .unwrap()
        {
            KiloDevicePoll::Approved(token) => {
                assert_eq!(token.token, "kilo-token");
                assert_eq!(token.account_label, "user@example.com");
            }
            other => panic!("expected approval, got {other:?}"),
        }
        match classify_kilo_poll_response(
            200,
            r#"{"access_token":"tok-2","user":{"email":"nested@example.com"}}"#,
        )
        .unwrap()
        {
            KiloDevicePoll::Approved(token) => {
                assert_eq!(token.token, "tok-2");
                assert_eq!(token.account_label, "nested@example.com");
            }
            other => panic!("expected approval, got {other:?}"),
        }
        match classify_kilo_poll_response(200, r#"{"apiKey":"kilo-bot"}"#).unwrap() {
            KiloDevicePoll::Approved(token) => {
                assert_eq!(token.token, "kilo-bot");
                assert_eq!(token.account_label, "Kilo account");
            }
            other => panic!("expected approval, got {other:?}"),
        }
        let denied = classify_kilo_poll_response(403, "").unwrap_err();
        assert!(denied.starts_with("OAUTH_CANCELLED:"));
        let expired = classify_kilo_poll_response(410, "").unwrap_err();
        assert!(expired.starts_with("OAUTH_TIMEOUT:"));
        let missing = classify_kilo_poll_response(200, "{}").unwrap_err();
        assert!(missing.starts_with("OAUTH_FAILED:"));
    }

    #[test]
    fn kilo_catalog_pins_auto_free_first_and_orders_live_models_after_curated() {
        let curated = curated_models("kilo");
        let expected_ids = [
            "kilo-auto/free",
            "nvidia/nemotron-3.5-super-vl:free",
            "nvidia/nemotron-3.5-lightning:free",
            "google/gemma-4-31b-it:free",
            "z-ai/glm-5.3:free",
            "upstage/solar-mini-4-5-free",
        ];
        let ids: Vec<&str> = curated.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, expected_ids);
        assert_eq!(curated[0].label, "Auto Free");
        assert_eq!(curated_models("kilocode"), curated);

        let live = vec![
            ModelInfo {
                id: "openai/gpt-5.4".into(),
                label: "Live Paid".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "kilo-auto/free".into(),
                label: "Live Auto Free".into(),
                supports_vision: true,
                supports_tools: true,
            },
            ModelInfo {
                id: "z-ai/glm-5.3:free".into(),
                label: "Live GLM".into(),
                supports_vision: false,
                supports_tools: true,
            },
        ];
        let ordered = order_kilo_models(merge_models(live, curated.clone()), &curated);
        assert_eq!(ordered[0].id, "kilo-auto/free");
        assert_eq!(ordered[0].label, "Live Auto Free");
        assert_eq!(
            ordered
                .iter()
                .take(expected_ids.len())
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            expected_ids
        );
        assert_eq!(ordered.last().map(|model| model.id.as_str()), Some("openai/gpt-5.4"));
        assert_eq!(
            ordered.iter().filter(|model| model.id == "kilo-auto/free").count(),
            1
        );
    }

    #[test]
    fn openai_catalog_and_kilo_defaults_match_contract() {
        let ids: Vec<String> = curated_models("openai")
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(
            ids,
            vec!["gpt-5.4-mini", "gpt-5.4", "gpt-4.1", "o4-mini", "gpt-4o"]
        );
        assert_eq!(default_base_url("kilo"), Some(KILO_DEFAULT_BASE));
        assert_eq!(default_base_url("kilocode"), Some(KILO_DEFAULT_BASE));
        assert_eq!(
            KILO_DEFAULT_BASE,
            "https://ai-gateway.kilo.ai/api/v1"
        );
    }

    #[test]
    fn auth_capabilities_advertise_kilo_and_openai_oauth() {
        let capabilities = auth_capabilities().unwrap();
        assert!(capabilities.openrouter_oauth_available);
        assert!(capabilities.kilo_oauth_available);
        assert!(capabilities.openai_oauth_available);
        assert!(!capabilities.google_oauth_available);
        let value = serde_json::to_value(&capabilities).unwrap();
        assert_eq!(value["openrouterOauthAvailable"], true);
        assert_eq!(value["kiloOauthAvailable"], true);
        assert_eq!(value["openaiOauthAvailable"], true);
        assert_eq!(value["googleOauthAvailable"], false);
        assert_eq!(
            value["googleAiStudioUrl"],
            "https://aistudio.google.com/apikey"
        );
    }

    #[test]
    fn oauth_provider_aliases_normalize_to_canonical_ids() {
        assert_eq!(normalize_oauth_provider(" openrouter ").unwrap(), "openrouter");
        assert_eq!(normalize_oauth_provider("Kilo").unwrap(), "kilo");
        assert_eq!(normalize_oauth_provider("kilocode").unwrap(), "kilo");
        assert_eq!(normalize_oauth_provider("chatgpt").unwrap(), "openai");
        assert_eq!(normalize_oauth_provider("OPENAI").unwrap(), "openai");
        let google = normalize_oauth_provider("google").unwrap_err();
        assert!(google.starts_with("INVALID_PROVIDER:"));
        let unknown = normalize_oauth_provider("unknown").unwrap_err();
        assert!(unknown.starts_with("INVALID_PROVIDER:"));
    }

    #[test]
    fn openai_siwc_client_id_resolution_and_authorize_url() {
        assert_eq!(
            resolve_openai_client_id(None, None, None),
            OPENAI_DYNAMIC_CLIENT_ID
        );
        assert_eq!(
            resolve_openai_client_id(Some("   "), None, Some("oaiapp_cached")),
            "oaiapp_cached"
        );
        assert_eq!(
            resolve_openai_client_id(None, Some("build_id"), Some("oaiapp_cached")),
            "build_id"
        );
        assert_eq!(
            resolve_openai_client_id(Some("env_id"), Some("build_id"), Some("oaiapp_cached")),
            "env_id"
        );

        let redirect = "http://127.0.0.1:45678/callback";
        let url = build_openai_authorize_url(
            OPENAI_DYNAMIC_CLIENT_ID,
            redirect,
            "state-1",
            "nonce-1",
            "challenge-1",
            "urn:uuid:host-1",
        )
        .unwrap();
        assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        let params: std::collections::HashMap<String, String> = reqwest::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(params.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(
            params.get("client_id").map(String::as_str),
            Some(OPENAI_DYNAMIC_CLIENT_ID)
        );
        assert_eq!(params.get("redirect_uri").map(String::as_str), Some(redirect));
        assert_eq!(params.get("scope").map(String::as_str), Some(OPENAI_SCOPES));
        assert!(params["scope"].contains("chatgpt.tokens.use.direct"));
        assert!(params["scope"].contains("resource.invoke"));
        assert_eq!(
            params.get("resource").map(String::as_str),
            Some(OPENAI_RESOURCE)
        );
        assert_eq!(
            params.get("code_challenge").map(String::as_str),
            Some("challenge-1")
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(params.get("state").map(String::as_str), Some("state-1"));
        assert_eq!(params.get("nonce").map(String::as_str), Some("nonce-1"));
        assert_eq!(
            params.get("ext_agent_host_id").map(String::as_str),
            Some("urn:uuid:host-1")
        );
        assert_eq!(
            params.get("agent_name_hint").map(String::as_str),
            Some("Prism")
        );

        let repeat = build_openai_authorize_url(
            "oaiapp_123",
            redirect,
            "state-2",
            "nonce-2",
            "challenge-2",
            "urn:uuid:host-1",
        )
        .unwrap();
        let repeat_params: std::collections::HashMap<String, String> = reqwest::Url::parse(&repeat)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(
            repeat_params.get("client_id").map(String::as_str),
            Some("oaiapp_123")
        );
        assert!(repeat_params.get("agent_name_hint").is_none());
        assert_eq!(
            repeat_params.get("ext_agent_host_id").map(String::as_str),
            Some("urn:uuid:host-1")
        );
    }

    #[test]
    fn openai_host_metadata_generates_persistent_host_id_and_issued_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("openai-oauth-host.json");
        let first = load_or_init_openai_host_metadata(&path).unwrap();
        assert!(first.ext_agent_host_id.starts_with("urn:uuid:"));
        assert!(first.issued_client_id.is_none());
        let raw = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value["ext_agent_host_id"].as_str(),
            Some(first.ext_agent_host_id.as_str())
        );
        assert!(value.get("issued_client_id").is_some());

        let second = load_or_init_openai_host_metadata(&path).unwrap();
        assert_eq!(second.ext_agent_host_id, first.ext_agent_host_id);

        let updated = OpenAiHostMetadata {
            issued_client_id: Some("oaiapp_xyz".into()),
            ..first.clone()
        };
        save_openai_host_metadata(&path, &updated).unwrap();
        let third = load_or_init_openai_host_metadata(&path).unwrap();
        assert_eq!(third.ext_agent_host_id, first.ext_agent_host_id);
        assert_eq!(third.issued_client_id.as_deref(), Some("oaiapp_xyz"));
    }

    #[test]
    fn oauth_callback_query_parses_code_and_issued_client_id() {
        assert_eq!(
            parse_oauth_callback_query("code=abc%2F123&state=s1&client_id=oaiapp_123"),
            Some(OAuthCallback {
                code: "abc/123".into(),
                client_id: Some("oaiapp_123".into()),
            })
        );
        assert_eq!(
            parse_oauth_callback_query("code=abc&state=s1"),
            Some(OAuthCallback {
                code: "abc".into(),
                client_id: None,
            })
        );
        assert_eq!(
            parse_oauth_callback_query("code=abc&client_id="),
            Some(OAuthCallback {
                code: "abc".into(),
                client_id: None,
            })
        );
        assert!(parse_oauth_callback_query("state=s1").is_none());
        assert!(parse_oauth_callback_query("code=").is_none());
    }

    #[test]
    fn openai_token_form_and_jwt_decode_fallback_label() {
        let form = openai_token_form("code-1", "http://127.0.0.1/cb", "oaiapp_1", "verifier-1");
        assert_eq!(
            form,
            vec![
                ("grant_type", "authorization_code"),
                ("code", "code-1"),
                ("redirect_uri", "http://127.0.0.1/cb"),
                ("client_id", "oaiapp_1"),
                ("code_verifier", "verifier-1"),
            ]
        );

        let payload = serde_json::json!({"sub": "user-123"});
        let token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(payload.to_string())
        );
        assert_eq!(
            decode_jwt_email(&token, "ChatGPT account").as_deref(),
            Some("ChatGPT account user-123")
        );
        assert_eq!(
            decode_jwt_email(&token, "Google account").as_deref(),
            Some("Google account user-123")
        );
        let with_email = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(
                serde_json::json!({"email": "chatgpt@example.com", "sub": "user-123"}).to_string()
            )
        );
        assert_eq!(
            decode_jwt_email(&with_email, "ChatGPT account").as_deref(),
            Some("chatgpt@example.com")
        );
        let parsed = parse_openai_token_response(
            &serde_json::json!({
                "access_token": "access-1",
                "refresh_token": "refresh-1",
                "expires_in": 3600,
                "id_token": token,
            }),
            1_000_000,
        )
        .unwrap();
        assert_eq!(parsed.access_token, "access-1");
        assert_eq!(parsed.refresh_token.as_deref(), Some("refresh-1"));
        assert_eq!(parsed.expires_at, Some(1_000_000 + 3_600_000));
        assert_eq!(parsed.account_label, "ChatGPT account user-123");
    }

    #[test]
    fn openai_refresh_form_and_rolling_refresh_token_rotation() {
        let mut record = StoredOAuth {
            provider: "openai".into(),
            access_token: "old-access".into(),
            refresh_token: Some("refresh-1".into()),
            expires_at: Some(1),
            account_label: String::new(),
            client_id: Some("oaiapp_123".into()),
            client_secret: None,
            token_endpoint: Some(OPENAI_TOKEN_URL.into()),
        };
        let form = refresh_form(&record).unwrap();
        assert!(form.contains(&("grant_type".to_string(), "refresh_token".to_string())));
        assert!(form.contains(&("refresh_token".to_string(), "refresh-1".to_string())));
        assert!(form.contains(&("client_id".to_string(), "oaiapp_123".to_string())));
        assert!(!form.iter().any(|(key, _)| key == "client_secret"));

        let jwt = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(serde_json::json!({"sub": "acct-9"}).to_string())
        );
        apply_refresh_response(
            &mut record,
            &serde_json::json!({
                "access_token": "access-2",
                "refresh_token": "refresh-2",
                "expires_in": 3600,
                "id_token": jwt,
            }),
        )
        .unwrap();
        assert_eq!(record.access_token, "access-2");
        assert_eq!(record.refresh_token.as_deref(), Some("refresh-2"));
        assert_eq!(record.account_label, "ChatGPT account acct-9");
        assert_eq!(record.client_id.as_deref(), Some("oaiapp_123"));
        assert_eq!(record.token_endpoint.as_deref(), Some(OPENAI_TOKEN_URL));

        // A refresh response that omits the rotated token keeps the stored one.
        apply_refresh_response(
            &mut record,
            &serde_json::json!({"access_token": "access-3", "expires_in": 3600}),
        )
        .unwrap();
        assert_eq!(record.access_token, "access-3");
        assert_eq!(record.refresh_token.as_deref(), Some("refresh-2"));
    }
}
