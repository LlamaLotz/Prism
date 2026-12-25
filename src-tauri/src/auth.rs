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
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const KEYCHAIN_SERVICE: &str = "com.prism.app.models";
const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);
/// Token endpoint kept for legacy stored Google OAuth records that still
/// refresh in the keychain; new Google connections use a Gemini API key.
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_AI_STUDIO_URL: &str = "https://aistudio.google.com/apikey";
const OPENROUTER_AUTH_URL: &str = "https://openrouter.ai/auth";
const OPENROUTER_EXCHANGE_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/auth/key";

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

/// Blocks until the loopback callback delivers `code`, or the timeout expires.
fn wait_for_oauth_code(
    listener: &TcpListener,
    expected_state: &str,
    require_state: bool,
) -> Result<String, String> {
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
                let Some(code) = query_param(query, "code").filter(|code| !code.is_empty()) else {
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
                return Ok(code);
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

fn decode_jwt_email(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("email")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("sub")
                .and_then(|v| v.as_str())
                .map(|sub| format!("Google account {sub}"))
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
    let code = wait_for_oauth_code(&listener, &state, false)?;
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
        google_oauth_available: false,
        google_ai_studio_url: GOOGLE_AI_STUDIO_URL.to_string(),
    })
}

#[tauri::command]
pub async fn auth_start_oauth(
    _app: tauri::AppHandle,
    request: AuthStartOAuthRequest,
) -> Result<OAuthSession, String> {
    let provider = request.provider.trim().to_lowercase();
    if provider == "google" {
        return Err(google_oauth_removed_message());
    }
    if provider != "openrouter" {
        return Err(format!(
            "INVALID_PROVIDER: {provider} does not support OAuth sign-in."
        ));
    }
    tauri::async_runtime::spawn_blocking(oauth_openrouter)
        .await
        .map_err(|e| format!("OAUTH_FAILED: {e}"))?
}

#[tauri::command]
pub fn auth_disconnect(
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
        if let Some(mut cfg) = crate::config::load_runtime_config(&app) {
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
            if changed {
                let _ = crate::config::save_runtime_config(&app, &cfg);
            }
        }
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
        if let Some(label) = value
            .get("id_token")
            .and_then(|v| v.as_str())
            .and_then(decode_jwt_email)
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

// ---------------------------------------------------------------------------
// Provider catalog + probes
// ---------------------------------------------------------------------------

const GOOGLE_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";

pub(crate) fn default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "openrouter" => Some("https://openrouter.ai/api/v1"),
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
        "openai" => &[
            ("gpt-4o-mini", "GPT-4o mini", true, true),
            ("gpt-4o", "GPT-4o", true, true),
            ("gpt-4.1-mini", "GPT-4.1 mini", true, true),
            ("o3-mini", "o3-mini", false, true),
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
        let request = crate::knowledge::models::apply_openrouter_headers(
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
    let request = crate::knowledge::models::apply_openrouter_headers(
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
        let request = crate::knowledge::models::apply_openrouter_headers(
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
    let request = crate::knowledge::models::apply_openrouter_headers(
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
    let key = resolve_credential_for_request(
        &provider,
        request.api_key.as_deref(),
        request.credential_ref.as_deref(),
        request.auth_mode.as_deref(),
    )
    .await?;
    let started = Instant::now();
    let result = fetch_live_models(&provider, &base, key.as_deref()).await;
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
    let key = resolve_credential_for_request(
        &provider,
        request.api_key.as_deref(),
        request.credential_ref.as_deref(),
        request.auth_mode.as_deref(),
    )
    .await?;
    let curated = curated_models(&provider);
    match fetch_live_models(&provider, &base, key.as_deref()).await {
        Ok((live, _)) => Ok(ProviderModelsResponse {
            models: if provider == "openrouter" {
                order_openrouter_models(merge_models(live, curated.clone()), &curated)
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
        Err((_, _)) if provider == "openrouter" => {
            // OpenRouter's /models endpoint can fail when an account has no
            // credits or is temporarily rate limited; the verified free
            // catalog still populates the picker.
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
}
