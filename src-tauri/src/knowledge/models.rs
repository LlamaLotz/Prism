//! All managed external content requests require a Rust-side policy decision.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use super::provider_limits::{self, Call, Limiter, Reply, Report, WaitClock};
#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyMode {
    StrictLocal,
    #[default]
    AskBeforeCloud,
    Hybrid,
    CloudAllowed,
}
#[derive(Clone, Copy, Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestTimeoutMode {
    #[default]
    UntilFailure,
    Custom,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub privacy: PrivacyMode,
    pub idle_seconds: u64,
    pub routes: std::collections::HashMap<String, String>,
    pub providers: Vec<ConfiguredModel>,
    pub request_timeout_mode: RequestTimeoutMode,
    pub request_timeout_seconds: u64,
}
impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            privacy: PrivacyMode::AskBeforeCloud,
            idle_seconds: 300,
            routes: Default::default(),
            providers: vec![],
            request_timeout_mode: RequestTimeoutMode::UntilFailure,
            request_timeout_seconds: 180,
        }
    }
}
impl ModelSettings {
    /// `None` means no total request deadline (the historical behavior).
    /// Custom deadlines are clamped so a saved config cannot pin a request
    /// forever or abort before a handshake can finish.
    pub fn request_timeout(&self) -> Option<Duration> {
        match self.request_timeout_mode {
            RequestTimeoutMode::UntilFailure => None,
            RequestTimeoutMode::Custom => Some(Duration::from_secs(
                self.request_timeout_seconds.clamp(10, 3600),
            )),
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConfiguredModel {
    pub id: String,
    pub name: String,
    pub config: crate::config::OmniRouteConfig,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub destination: String,
    pub task: String,
    pub scope: String,
    pub payload_hash: String,
    pub vault_id: String,
    #[serde(skip)]
    pub generation: String,
    #[serde(skip)]
    pub expires: Instant,
    #[serde(skip)]
    pub decision: Option<bool>,
    #[serde(skip)]
    pub notify: Arc<tokio::sync::Notify>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequest {
    #[serde(default)]
    pub provider_id: Option<String>,
    pub task: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Optional provider-agnostic tool/function schema. Entries may be in
    /// OpenAI form (`{type:"function", function:{...}}`) or `{name,
    /// description, parameters}` form. Native tool calls come back as JSON
    /// tool-call blocks so existing text-based agent loops stay compatible.
    #[serde(default)]
    pub tools: Option<serde_json::Value>,
    /// Reply limit for providers that need one; [`DEFAULT_MAX_OUTPUT_TOKENS`]
    /// when absent.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 4096;
/// An answer, and whether it stopped at the output limit. Tool calls of a cut
/// answer are left out: one may be half written.
#[derive(Debug, PartialEq)]
pub(crate) struct Completion {
    pub text: String,
    pub cut: bool,
}
impl Completion {
    /// For callers that parse the answer: a cut one is not an answer.
    pub fn complete(self) -> Result<String, String> {
        if self.cut {
            Err(provider_limits::CUT_OFF.into())
        } else {
            Ok(self.text)
        }
    }
}
fn finished(text: &str, calls: &[ToolCall], cut: bool) -> Result<Completion, String> {
    let text = if cut { text.to_string() } else { render_tool_calls(text, calls) };
    if !text.trim().is_empty() {
        Ok(Completion { text, cut })
    } else if cut {
        Err(provider_limits::CUT_OFF.into())
    } else {
        Err("Provider returned no text".into())
    }
}
/// Whether a reply or stream event says the output limit ended the answer.
fn stopped_at_limit(body: &serde_json::Value) -> bool {
    body.pointer("/candidates/0/finishReason").and_then(|v| v.as_str()) == Some("MAX_TOKENS")
        || body.pointer("/choices/0/finish_reason").and_then(|v| v.as_str()) == Some("length")
        || body["stop_reason"] == "max_tokens"
        || body.pointer("/delta/stop_reason").and_then(|v| v.as_str()) == Some("max_tokens")
}
/// Why Google gave no text, when it says that it blocked the request.
fn google_block(body: &serde_json::Value) -> Option<String> {
    let reason = body
        .pointer("/promptFeedback/blockReason")
        .or_else(|| body.pointer("/candidates/0/finishReason"))
        .and_then(|v| v.as_str())?;
    ["SAFETY", "RECITATION", "BLOCKLIST", "PROHIBITED_CONTENT", "SPII", "OTHER", "IMAGE_SAFETY"]
        .contains(&reason)
        .then(|| format!("Google blocked this answer ({reason}). Rephrase the request or change the selected sources."))
}
#[derive(Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}
#[tauri::command]
pub fn list_approvals(app: tauri::AppHandle) -> Result<Vec<Approval>, String> {
    let s = super::current(&app)?;
    let runtime = app.state::<super::KnowledgeRuntime>();
    let mut a = runtime.approvals.lock().unwrap();
    a.retain(|_, a| a.expires > Instant::now() && a.generation == s.generation);
    Ok(a.values()
        .filter(|a| a.decision.is_none())
        .cloned()
        .collect())
}
#[tauri::command]
pub fn resolve_approval(app: tauri::AppHandle, id: String, approved: bool) -> Result<(), String> {
    let scope = super::current(&app)?;
    let runtime = app.state::<super::KnowledgeRuntime>();
    let notify = {
        let mut guard = runtime.approvals.lock().unwrap();
        let a = guard.get_mut(&id).ok_or("Approval expired")?;
        if a.generation != scope.generation || a.expires <= Instant::now() {
            return Err("Approval expired".into());
        }
        a.decision = Some(approved);
        a.notify.clone()
    };
    notify.notify_waiters();
    Ok(())
}

#[derive(Debug, PartialEq)]
enum PolicyDecision {
    Allow,
    Ask,
    Deny,
}
fn policy(mode: &PrivacyMode, local: bool, explicit_cloud: bool) -> PolicyDecision {
    if local {
        return PolicyDecision::Allow;
    }
    match mode {
        PrivacyMode::StrictLocal => PolicyDecision::Deny,
        PrivacyMode::CloudAllowed => PolicyDecision::Allow,
        PrivacyMode::Hybrid if explicit_cloud => PolicyDecision::Allow,
        _ => PolicyDecision::Ask,
    }
}

/// Reason a clarification prompt was waiting, tracked so research fetch
/// deadlines can exclude time the user spent deciding.
static APPROVAL_WAIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn record_approval_wait(started: Instant) {
    let elapsed = started.elapsed().as_millis() as u64;
    APPROVAL_WAIT_MS.fetch_add(elapsed, std::sync::atomic::Ordering::Relaxed);
}

/// Total milliseconds spent inside user approval waits since process start.
pub(crate) fn approval_wait_millis() -> u64 {
    APPROVAL_WAIT_MS.load(std::sync::atomic::Ordering::Relaxed)
}

struct Grant {
    expires: Instant,
    run_id: Option<String>,
}

static GRANTS: OnceLock<Mutex<HashMap<String, Grant>>> = OnceLock::new();

fn grants() -> &'static Mutex<HashMap<String, Grant>> {
    GRANTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn grant_storage_key(generation: &str, task: &str, scope: Option<&str>) -> String {
    format!("{generation}\x1f{task}\x1f{}", scope.unwrap_or("*"))
}

fn insert_grant(
    generation: &str,
    task: &str,
    scope: Option<&str>,
    run_id: Option<String>,
    expires: Instant,
) {
    let mut map = grants().lock().unwrap();
    let now = Instant::now();
    map.retain(|_, grant| grant.expires > now);
    map.insert(
        grant_storage_key(generation, task, scope),
        Grant { expires, run_id },
    );
}

fn has_grant(generation: &str, task: &str, scope: Option<&str>) -> bool {
    let now = Instant::now();
    let mut map = grants().lock().unwrap();
    map.retain(|_, grant| grant.expires > now);
    let wildcard = map.contains_key(&grant_storage_key(generation, task, None));
    let scoped = scope.is_some_and(|scope| {
        map.contains_key(&grant_storage_key(generation, task, Some(scope)))
    });
    wildcard || scoped
}

/// Removes grants that belonged to a finished research run.
pub(crate) fn revoke_run_grants(run_id: &str) {
    let mut map = grants().lock().unwrap();
    map.retain(|_, grant| grant.run_id.as_deref() != Some(run_id));
}

/// Runs one up-front approval for a whole research run, then grants the
/// run's downstream search/fetch/model requests for its lifetime.
pub(crate) async fn authorize_research_run(
    app: &tauri::AppHandle,
    scope: &super::Scope,
    query: &str,
    run_id: &str,
) -> Result<(), String> {
    authorize_async_granted(
        app,
        "Public web research and source pages",
        "RESEARCH_RUN",
        query,
        false,
        true,
        None,
    )
    .await?;
    let expires = Instant::now() + Duration::from_secs(900);
    for task in ["RESEARCH", "WEB_SEARCH"] {
        insert_grant(
            &scope.generation,
            task,
            None,
            Some(run_id.to_string()),
            expires,
        );
    }
    Ok(())
}

fn approval_scope_for_request(request: &ModelRequest) -> Option<String> {
    if let Some(session) = request
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|session| !session.is_empty())
    {
        return Some(format!("session:{session}"));
    }
    request
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .map(|provider| format!("provider:{provider}"))
}

/// Synchronous authorization entry point for blocking worker threads.
pub fn authorize(
    app: &tauri::AppHandle,
    destination: &str,
    task: &str,
    payload: &str,
    local: bool,
    explicit_cloud: bool,
) -> Result<(), String> {
    tauri::async_runtime::block_on(authorize_async_granted(
        app,
        destination,
        task,
        payload,
        local,
        explicit_cloud,
        None,
    ))
}

/// Async authorization entry point for Tokio workers.
/// Scoped variant for session/agent-turn/trace grants: one approval allows
/// repeated requests sharing the same `grant_scope` for ten minutes.
pub(crate) async fn authorize_async_scoped(
    app: &tauri::AppHandle,
    destination: &str,
    task: &str,
    payload: &str,
    local: bool,
    explicit_cloud: bool,
    grant_scope: Option<&str>,
) -> Result<(), String> {
    authorize_async_granted(
        app,
        destination,
        task,
        payload,
        local,
        explicit_cloud,
        grant_scope,
    )
    .await
}

pub async fn authorize_async(
    app: &tauri::AppHandle,
    destination: &str,
    task: &str,
    payload: &str,
    local: bool,
    explicit_cloud: bool,
) -> Result<(), String> {
    authorize_async_granted(
        app,
        destination,
        task,
        payload,
        local,
        explicit_cloud,
        None,
    )
    .await
}

async fn authorize_async_granted(
    app: &tauri::AppHandle,
    destination: &str,
    task: &str,
    payload: &str,
    local: bool,
    explicit_cloud: bool,
    grant_scope: Option<&str>,
) -> Result<(), String> {
    let settings = crate::config::load_runtime_config(app).unwrap_or_default();
    match policy(&settings.models.privacy, local, explicit_cloud) {
        PolicyDecision::Allow => return Ok(()),
        PolicyDecision::Deny => {
            return Err("Strict Local blocks this external content request".into())
        }
        PolicyDecision::Ask => {}
    }
    let scope = super::current(app)?;
    if has_grant(&scope.generation, task, grant_scope) {
        return Ok(());
    }
    let runtime = app.state::<super::KnowledgeRuntime>();
    let id = uuid::Uuid::new_v4().to_string();
    let approval = Approval {
        id: id.clone(),
        destination: destination.into(),
        task: task.into(),
        scope: if task == "EXTRACT" {
            "The subprocess can read the selected source and vault. Its external requests cannot be inspected individually.".into()
        } else {
            format!("{} bytes of request content", payload.len())
        },
        payload_hash: super::blocks::hash(payload),
        vault_id: scope.vault_id.clone(),
        generation: scope.generation.clone(),
        expires: Instant::now() + Duration::from_secs(600),
        decision: None,
        notify: Arc::new(tokio::sync::Notify::new()),
    };
    super::jobs::approval_wait(true)?;
    runtime
        .approvals
        .lock()
        .unwrap()
        .insert(id.clone(), approval);
    let c = crate::db::init_db(app)?;
    super::emit(app, &c, &scope.vault_id, "approval_required", &id)?;
    let wait_started = Instant::now();
    loop {
        if let Err(error) = super::jobs::checkpoint() {
            runtime.approvals.lock().unwrap().remove(&id);
            record_approval_wait(wait_started);
            return Err(error);
        }
        let mode = crate::config::load_runtime_config(app)
            .unwrap_or_default()
            .models
            .privacy;
        if mode == PrivacyMode::StrictLocal || super::current(app)?.generation != scope.generation {
            runtime.approvals.lock().unwrap().remove(&id);
            record_approval_wait(wait_started);
            return Err("Privacy policy or vault changed".into());
        }
        let (decision, notify) = {
            let mut guard = runtime.approvals.lock().unwrap();
            let Some(a) = guard.get(&id) else {
                record_approval_wait(wait_started);
                return Err("Approval expired".into());
            };
            if a.expires <= Instant::now() {
                guard.remove(&id);
                record_approval_wait(wait_started);
                return Err("Cloud approval timed out".into());
            }
            let notify = a.notify.clone();
            if let Some(yes) = a.decision {
                guard.remove(&id);
                (Some(yes), notify)
            } else {
                (None, notify)
            }
        };
        if let Some(yes) = decision {
            record_approval_wait(wait_started);
            if yes {
                if let Some(grant_scope) = grant_scope {
                    insert_grant(
                        &scope.generation,
                        task,
                        Some(grant_scope),
                        None,
                        Instant::now() + Duration::from_secs(600),
                    );
                }
                return super::jobs::approval_wait(false);
            }
            return Err("Cloud request denied".into());
        }
        tokio::select! {
            _ = notify.notified() => {},
            _ = tokio::time::sleep(Duration::from_millis(100)) => {},
        }
    }
}

static CANCELS: OnceLock<Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>> = OnceLock::new();

fn cancels() -> &'static Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>> {
    CANCELS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Removes its notify entry when the model call ends, including on timeout,
/// cancellation, or an early provider error.
struct CancelRegistration {
    request_id: String,
    notify: Arc<tokio::sync::Notify>,
}

impl CancelRegistration {
    fn register(request_id: &str) -> Self {
        let notify = Arc::new(tokio::sync::Notify::new());
        cancels()
            .lock()
            .unwrap()
            .entry(request_id.to_string())
            .or_default()
            .push(notify.clone());
        Self {
            request_id: request_id.to_string(),
            notify,
        }
    }
}

impl Drop for CancelRegistration {
    fn drop(&mut self) {
        if let Ok(mut map) = cancels().lock() {
            if let Some(entries) = map.get_mut(&self.request_id) {
                entries.retain(|notify| !Arc::ptr_eq(notify, &self.notify));
                if entries.is_empty() {
                    map.remove(&self.request_id);
                }
            }
        }
    }
}

/// Wakes every active model call registered under `request_id`. A call that
/// has not reached its `select!` yet still observes the stored permit.
pub fn cancel_model_request(request_id: &str) {
    let entries = cancels()
        .lock()
        .ok()
        .and_then(|map| map.get(request_id).cloned())
        .unwrap_or_default();
    for notify in entries {
        // A stored permit closes the registration/await race; waking current
        // waiters covers calls already inside the select.
        notify.notify_waiters();
        notify.notify_one();
    }
}

#[tauri::command(rename = "cancel_model_request")]
pub fn cancel_model_request_command(request_id: String) -> Result<(), String> {
    cancel_model_request(&request_id);
    Ok(())
}

#[tauri::command]
pub async fn execute_model(app: tauri::AppHandle, request: ModelRequest) -> Result<serde_json::Value, String> {
    let answer = run_model_job(app, request).await?;
    Ok(if answer.cut {
        serde_json::json!({"content": answer.text, "truncated": true})
    } else {
        serde_json::Value::String(answer.text)
    })
}
/// `execute_model` for callers in Rust.
pub(crate) async fn run_model_job(app: tauri::AppHandle, request: ModelRequest) -> Result<Completion, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = super::blocks::hash(&format!(
            "{}:{}:{}:{}",
            request.task,
            serde_json::to_string(&request.messages).map_err(|e| e.to_string())?,
            serde_json::to_string(&crate::config::load_runtime_config(&app))
                .map_err(|e| e.to_string())?,
            request.request_id.as_deref().unwrap_or("")
        ));
        super::jobs::run(
            &app,
            "MODEL",
            80,
            &key,
            serde_json::json!({"task":request.task}),
            |_| tauri::async_runtime::block_on(execute_inner(&app, request, None, None)),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
pub(crate) async fn execute(app: &tauri::AppHandle, request: ModelRequest) -> Result<String, String> {
    execute_inner(app, request, None, None).await?.complete()
}
/// [`execute`] that says what it waits for, for callers with their own card.
pub(crate) async fn execute_reporting(
    app: &tauri::AppHandle,
    request: ModelRequest,
    report: &Report<'_>,
) -> Result<String, String> {
    execute_inner(app, request, None, Some(report)).await?.complete()
}
pub(crate) async fn execute_stream<F: Fn(&str) + Send + Sync>(app: &tauri::AppHandle, request: ModelRequest, callback: F) -> Result<Completion, String> {
    execute_inner(app, request, Some(&callback), None).await
}
fn emit_phase(
    app: &tauri::AppHandle,
    vault_path: Option<&str>,
    session_id: Option<&str>,
    request_id: Option<&str>,
    phase: &str,
) {
    let (Some(vault_path), Some(session_id), Some(request_id)) =
        (vault_path, session_id, request_id)
    else {
        return;
    };
    let _ = app.emit(
        "study-chat-phase",
        serde_json::json!({
            "vaultPath": vault_path,
            "sessionId": session_id,
            "requestId": request_id,
            "phase": phase,
        }),
    );
}

pub(super) fn reqwest_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "TIMEOUT: The AI request timed out".into()
    } else if error.is_connect() {
        "SERVICE_UNAVAILABLE: Provider connection failed".into()
    } else if error.is_body() || error.is_decode() {
        "CONNECTION_LOST: Provider response was interrupted; retry manually".into()
    } else {
        "PROVIDER_ERROR: Request failed; it may have reached the provider. Retry manually.".into()
    }
}

fn provider_detail(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(|message| message.as_str())
        .or_else(|| value.get("message").and_then(|message| message.as_str()))
        .or_else(|| value.get("error").and_then(|error| error.as_str()))?;
    let mut detail = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if detail.len() > 240 {
        detail.truncate(240);
        detail.push('…');
    }
    (!detail.is_empty()).then_some(detail)
}

fn status_error(status: reqwest::StatusCode, body: &str) -> String {
    let detail = provider_detail(body);
    let code = status.as_u16();
    if code == 408 || code == 504 {
        return match detail {
            Some(detail) => format!("TIMEOUT: Provider timed out ({code}): {detail}"),
            None => format!("TIMEOUT: Provider timed out ({code})"),
        };
    }

    let lower = body.to_lowercase();
    let authentication = lower.contains("api_key_invalid")
        || lower.contains("api key not valid")
        || lower.contains("invalid api key")
        || lower.contains("unauthenticated")
        || lower.contains("permission denied");
    let missing = lower.contains("not found")
        || lower.contains("does not exist")
        || lower.contains("unsupported model")
        || lower.contains("not supported for");
    let limited = lower.contains("resource_exhausted")
        || lower.contains("rate limit")
        || lower.contains("quota");
    let (kind, headline) = if code == 401 || code == 403 || authentication {
        ("AUTHENTICATION", "Provider rejected the credentials")
    } else if code == 404 || missing {
        (
            "MODEL_OR_ENDPOINT_MISSING",
            "Provider could not find the model or endpoint",
        )
    } else if code == 429 || limited {
        ("RATE_LIMITED", "Provider rate limited the request")
    } else {
        ("PROVIDER_ERROR", "Provider request failed")
    };

    match detail {
        Some(detail) => format!("{kind}: {headline} ({code}): {detail}"),
        None => format!("{kind}: {headline} ({code})"),
    }
}

/// Waits on a reqwest future while polling the job checkpoint every 100 ms, so
/// chat cancellation is observed even before the provider sends a first byte.
async fn polled<T>(
    future: impl std::future::Future<Output = Result<T, reqwest::Error>>,
) -> Result<T, String> {
    let mut future = std::pin::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => return result.map_err(|error| reqwest_error(&error)),
            _ = tokio::time::sleep(Duration::from_millis(100)) => super::jobs::checkpoint()?,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub tool: String,
    pub input: serde_json::Value,
}

#[derive(Clone, Debug)]
struct NormalizedTool {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

fn normalize_parameters(value: Option<&serde_json::Value>) -> serde_json::Value {
    let mut schema = match value {
        Some(serde_json::Value::Object(map)) => serde_json::Value::Object(map.clone()),
        _ => serde_json::json!({"type": "object", "properties": {}}),
    };
    if let Some(object) = schema.as_object_mut() {
        if object.get("type").is_none() {
            object.insert("type".into(), serde_json::json!("object"));
        }
        if object.get("type").and_then(|value| value.as_str()) == Some("object")
            && object.get("properties").is_none()
        {
            object.insert("properties".into(), serde_json::json!({}));
        }
    }
    schema
}

fn normalize_tools(tools: &serde_json::Value) -> Vec<NormalizedTool> {
    let entries: Vec<&serde_json::Value> = if let Some(array) = tools.as_array() {
        array.iter().collect()
    } else if let Some(array) = tools
        .get("tools")
        .or_else(|| tools.get("functions"))
        .and_then(|value| value.as_array())
    {
        array.iter().collect()
    } else {
        vec![tools]
    };
    let mut out = Vec::new();
    for entry in entries {
        let function = entry
            .get("function")
            .filter(|value| value.is_object())
            .unwrap_or(entry);
        let Some(name) = function
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let description = function
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let parameters = normalize_parameters(
            function
                .get("parameters")
                .or_else(|| function.get("input_schema"))
                .or_else(|| function.get("schema")),
        );
        if out
            .iter()
            .any(|existing: &NormalizedTool| existing.name == name)
        {
            continue;
        }
        out.push(NormalizedTool {
            name: name.to_string(),
            description,
            parameters,
        });
    }
    out
}

fn openai_tools_payload(tools: &[NormalizedTool]) -> serde_json::Value {
    serde_json::Value::Array(
        tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect(),
    )
}

fn anthropic_tools_payload(tools: &[NormalizedTool]) -> serde_json::Value {
    serde_json::Value::Array(
        tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                })
            })
            .collect(),
    )
}

fn sanitize_gemini_schema(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                if matches!(
                    key.as_str(),
                    "$schema" | "$id" | "additionalProperties" | "$defs" | "definitions"
                ) {
                    continue;
                }
                out.insert(key.clone(), sanitize_gemini_schema(value));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items.iter().map(sanitize_gemini_schema).collect(),
        ),
        other => other.clone(),
    }
}

fn gemini_function_declarations(tools: &[NormalizedTool]) -> serde_json::Value {
    serde_json::Value::Array(
        tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": sanitize_gemini_schema(&tool.parameters),
                })
            })
            .collect(),
    )
}

fn parse_arguments(value: Option<&serde_json::Value>) -> serde_json::Value {
    match value {
        Some(serde_json::Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(trimmed)
                    .unwrap_or_else(|_| serde_json::json!({"raw": trimmed}))
            }
        }
        Some(value) if !value.is_null() => value.clone(),
        _ => serde_json::json!({}),
    }
}

fn parse_openai_tool_calls(body: &serde_json::Value) -> Vec<ToolCall> {
    let mut calls = Vec::new();
    for message in [
        body.pointer("/choices/0/message"),
        body.pointer("/choices/0/delta"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(tool_calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
            for call in tool_calls {
                let function = call.get("function").unwrap_or(call);
                let name = function
                    .get("name")
                    .or_else(|| call.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if name.is_empty() {
                    continue;
                }
                calls.push(ToolCall {
                    tool: name.to_string(),
                    input: parse_arguments(
                        function.get("arguments").or_else(|| call.get("input")),
                    ),
                });
            }
        }
        if let Some(function) = message.get("function_call") {
            if let Some(name) = function.get("name").and_then(|v| v.as_str()) {
                if !name.trim().is_empty() {
                    calls.push(ToolCall {
                        tool: name.trim().to_string(),
                        input: parse_arguments(function.get("arguments")),
                    });
                }
            }
        }
    }
    calls
}

fn parse_anthropic_tool_calls(body: &serde_json::Value) -> Vec<ToolCall> {
    let mut calls = Vec::new();
    if let Some(parts) = body.get("content").and_then(|v| v.as_array()) {
        for part in parts {
            if part.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
                continue;
            }
            let Some(name) = part
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            calls.push(ToolCall {
                tool: name.to_string(),
                input: parse_arguments(part.get("input")),
            });
        }
    }
    calls
}

fn parse_gemini_tool_calls(body: &serde_json::Value) -> Vec<ToolCall> {
    let mut calls = Vec::new();
    if let Some(candidates) = body.get("candidates").and_then(|v| v.as_array()) {
        for candidate in candidates {
            if let Some(parts) = candidate
                .pointer("/content/parts")
                .and_then(|v| v.as_array())
            {
                for part in parts {
                    if let Some(call) = part.get("functionCall") {
                        let name = call
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        if name.is_empty() {
                            continue;
                        }
                        calls.push(ToolCall {
                            tool: name.to_string(),
                            input: parse_arguments(call.get("args")),
                        });
                    }
                }
            }
        }
    }
    calls
}

fn parse_gemini_body(body: &serde_json::Value) -> (String, Vec<ToolCall>) {
    let mut text = String::new();
    if let Some(candidates) = body.get("candidates").and_then(|v| v.as_array()) {
        if let Some(parts) = candidates.first().and_then(|c| c.pointer("/content/parts")).and_then(|v| v.as_array()) {
            for part in parts {
                // Reasoning is not part of the answer.
                if part.get("thought").and_then(|v| v.as_bool()) == Some(true) {
                    continue;
                }
                if let Some(chunk) = part.get("text").and_then(|v| v.as_str()) {
                    text.push_str(chunk);
                }
            }
        }
    }
    (text, parse_gemini_tool_calls(body))
}

fn parse_native_tool_calls(body: &serde_json::Value) -> Vec<ToolCall> {
    let mut calls = parse_openai_tool_calls(body);
    calls.extend(parse_anthropic_tool_calls(body));
    calls.extend(parse_gemini_tool_calls(body));
    let mut deduped = Vec::new();
    for call in calls {
        if !deduped
            .iter()
            .any(|existing: &ToolCall| existing.tool == call.tool && existing.input == call.input)
        {
            deduped.push(call);
        }
    }
    deduped
}

fn extract_response_text(body: &serde_json::Value) -> Option<String> {
    if body.get("choices").is_some() {
        let content = &body["choices"][0]["message"]["content"];
        if let Some(text) = content.as_str() {
            return Some(text.to_string());
        }
        if let Some(parts) = content.as_array() {
            let text = parts
                .iter()
                .filter_map(|part| {
                    part.get("text")
                        .and_then(|v| v.as_str())
                        .or_else(|| part.as_str())
                })
                .collect::<Vec<_>>()
                .join("");
            if !text.is_empty() {
                return Some(text);
            }
        }
        return None;
    }
    if let Some(parts) = body.get("content").and_then(|v| v.as_array()) {
        let text = parts
            .iter()
            .filter(|part| {
                part.get("type")
                    .and_then(|v| v.as_str())
                    .map(|kind| kind == "text")
                    .unwrap_or_else(|| part.get("text").is_some())
            })
            .filter_map(|part| part.get("text").and_then(|v| v.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        return (!text.is_empty()).then_some(text);
    }
    if body.get("candidates").is_some() {
        let (text, _) = parse_gemini_body(body);
        return (!text.is_empty()).then_some(text);
    }
    if let Some(text) = body.get("text").and_then(|v| v.as_str()) {
        return Some(text.to_string());
    }
    None
}

fn render_tool_calls(text: &str, calls: &[ToolCall]) -> String {
    if calls.is_empty() {
        return text.to_string();
    }
    let json = serde_json::to_string(calls).unwrap_or_else(|_| "[]".into());
    let fence = format!("```json\n{json}\n```");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        fence
    } else {
        format!("{trimmed}\n\n{fence}")
    }
}

#[derive(Default)]
struct StreamToolCall {
    name: String,
    arguments: String,
}

fn accumulate_openai_stream_tool_calls(accums: &mut Vec<StreamToolCall>, delta: &serde_json::Value) {
    if let Some(tool_calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
        for call in tool_calls {
            let index = call.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if accums.len() <= index {
                accums.resize_with(index + 1, StreamToolCall::default);
            }
            if let Some(name) = call
                .pointer("/function/name")
                .and_then(|v| v.as_str())
                .filter(|name| !name.is_empty())
            {
                accums[index].name = name.to_string();
            }
            if let Some(arguments) = call
                .pointer("/function/arguments")
                .and_then(|v| v.as_str())
            {
                accums[index].arguments.push_str(arguments);
            }
        }
    }
    if let Some(function) = delta.get("function_call") {
        if accums.is_empty() {
            accums.push(StreamToolCall::default());
        }
        if let Some(name) = function
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|name| !name.is_empty())
        {
            accums[0].name = name.to_string();
        }
        if let Some(arguments) = function.get("arguments").and_then(|v| v.as_str()) {
            accums[0].arguments.push_str(arguments);
        }
    }
}

fn accumulate_anthropic_stream_tool_calls(
    accums: &mut Vec<StreamToolCall>,
    item: &serde_json::Value,
) {
    match item.get("type").and_then(|v| v.as_str()) {
        Some("content_block_start") => {
            let block = &item["content_block"];
            if block.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                let index = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if accums.len() <= index {
                    accums.resize_with(index + 1, StreamToolCall::default);
                }
                if let Some(name) = block.get("name").and_then(|v| v.as_str()) {
                    accums[index].name = name.to_string();
                }
                if let Some(input) = block.get("input") {
                    if !input.is_null() {
                        accums[index].arguments.push_str(&input.to_string());
                    }
                }
            }
        }
        Some("content_block_delta") => {
            let delta = &item["delta"];
            if delta.get("type").and_then(|v| v.as_str()) == Some("input_json_delta") {
                let index = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if accums.len() <= index {
                    accums.resize_with(index + 1, StreamToolCall::default);
                }
                if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str()) {
                    accums[index].arguments.push_str(partial);
                }
            }
        }
        _ => {}
    }
}

fn finalize_stream_tool_calls(accums: &[StreamToolCall]) -> Vec<ToolCall> {
    accums
        .iter()
        .filter(|call| !call.name.trim().is_empty())
        .map(|call| ToolCall {
            tool: call.name.trim().to_string(),
            input: parse_arguments(Some(&serde_json::Value::String(call.arguments.clone()))),
        })
        .collect()
}

fn tools_unsupported(status: reqwest::StatusCode, detail: &str) -> bool {
    if !matches!(status.as_u16(), 400 | 404 | 422 | 501) {
        return false;
    }
    let lower = detail.to_lowercase();
    ["tool", "function", "unsupported parameter", "unknown field", "unknown parameter"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

fn is_local_model_url(url: &reqwest::Url, provider: &str) -> bool {
    if !is_loopback_url(url) {
        return false;
    }
    matches!(
        provider,
        "ollama"
            | "lmstudio"
            | "omniroute"
            | "llamacpp"
            | "local-llm"
            | "local"
            | crate::local_llm::PROVIDER_ID
    ) || crate::local_llm::is_managed_endpoint(url.as_str())
}

fn google_model_name(model: &str) -> String {
    model
        .trim()
        .trim_start_matches("models/")
        .to_lowercase()
}

fn google_native_base(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "https://generativelanguage.googleapis.com" {
        return "https://generativelanguage.googleapis.com/v1beta".to_string();
    }
    if trimmed.contains("aiplatform.googleapis.com") {
        return trimmed.to_string();
    }
    let trimmed = trimmed.strip_suffix("/openai").unwrap_or(trimmed);
    trimmed.trim_end_matches('/').to_string()
}

fn google_native_url(base: &str, model: &str, stream: bool, vertex: bool) -> String {
    let action = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    let base = base.trim_end_matches('/');
    if vertex || base.contains("aiplatform.googleapis.com") {
        let base = if base.contains("/v1") {
            base.to_string()
        } else {
            format!("{base}/v1")
        };
        format!("{base}/publishers/google/models/{model}:{action}")
    } else {
        format!("{base}/models/{model}:{action}")
    }
}

fn google_native_endpoints(base: &str, model: &str, stream: bool, key_is_aq: bool) -> Vec<String> {
    let primary_base = google_native_base(base);
    let primary_vertex = primary_base.contains("aiplatform.googleapis.com");
    let mut endpoints = vec![google_native_url(
        &primary_base,
        model,
        stream,
        primary_vertex,
    )];
    let studio_hosted = base.trim().is_empty()
        || base.contains("generativelanguage.googleapis.com")
        || primary_base.contains("generativelanguage.googleapis.com");
    if key_is_aq && !primary_vertex && studio_hosted {
        endpoints.push(google_native_url(
            "https://aiplatform.googleapis.com/v1",
            model,
            stream,
            true,
        ));
    }
    endpoints
}

fn google_native_payload(
    messages: &[Message],
    tools: &[NormalizedTool],
    temperature: f32,
    max_output_tokens: u32,
) -> serde_json::Value {
    let system = messages
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut contents: Vec<serde_json::Value> = Vec::new();
    for message in messages.iter().filter(|message| message.role != "system") {
        let role = if message.role == "assistant" {
            "model"
        } else {
            "user"
        };
        if let Some(last) = contents.last_mut() {
            if last.get("role").and_then(|v| v.as_str()) == Some(role) {
                if let Some(parts) = last.get_mut("parts").and_then(|v| v.as_array_mut()) {
                    parts.push(serde_json::json!({"text": message.content}));
                    continue;
                }
            }
        }
        contents.push(serde_json::json!({
            "role": role,
            "parts": [{"text": message.content}],
        }));
    }
    let mut payload = serde_json::json!({
        "contents": contents,
        "generationConfig": {
            "temperature": temperature,
            "maxOutputTokens": max_output_tokens,
        }
    });
    if !system.trim().is_empty() {
        payload["systemInstruction"] = serde_json::json!({
            "parts": [{"text": system}]
        });
    }
    if !tools.is_empty() {
        payload["tools"] = serde_json::json!([{
            "functionDeclarations": gemini_function_declarations(tools),
        }]);
    }
    payload
}

fn google_api_key_style(key: &str) -> bool {
    key.starts_with("AIza") || key.starts_with("AQ.")
}

fn append_google_key(url: String, key: &str) -> String {
    if !google_api_key_style(key) {
        return url;
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}key={}", urlencoding::encode(key))
}

/// Plain text request to a Google model, for tests that need a real reply.
#[cfg(test)]
pub(crate) async fn google_text(
    key: &str,
    model: &str,
    system: &str,
    user: &str,
    max_output_tokens: u32,
) -> Result<String, String> {
    let messages = [("system", system), ("user", user)].map(|(role, content)| Message {
        role: role.into(),
        content: content.into(),
    });
    let payload = google_native_payload(&messages, &[], 0.7, max_output_tokens);
    let endpoints = google_native_endpoints("", model, false, false);
    let clock = WaitClock::default();
    let report = |message: Option<&str>| println!("{}", message.unwrap_or("continuing"));
    let gate = provider_limits::gate_key("google", key, model);
    let mut call = Call::new(Limiter::global(), gate, "Google", false, &clock, &report);
    google_native_exchange(&reqwest::Client::new(), &endpoints, key, &payload, None, &mut call)
        .await?
        .complete()
}

/// The key never appears in an error, whole or as it stands in a URL.
fn redact(error: String, key: &str) -> String {
    if key.len() < 6 {
        return error;
    }
    error
        .replace(key, "***")
        .replace(urlencoding::encode(key).as_ref(), "***")
}

/// The address each key was last answered by, as hashes and origins only.
static GOOGLE_ADDRESSES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn google_addresses() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
    GOOGLE_ADDRESSES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn url_origin(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

/// Whether a refusal says that the key or model belongs to another address.
/// A limit or a fault of the provider never does.
fn belongs_elsewhere(status: u16, body: &str) -> bool {
    let lower = body.to_lowercase();
    match status {
        401 | 403 | 404 => true,
        400 => ["not supported", "unsupported location", "unsupported user location"]
            .iter()
            .any(|needle| lower.contains(needle)),
        _ => false,
    }
}

/// Reads a Gemini event stream. `shown` is set once answer text has gone out.
async fn read_google_stream(
    mut response: reqwest::Response,
    callback: Option<&(dyn Fn(&str) + Send + Sync)>,
    shown: &mut bool,
) -> Result<Completion, String> {
    let mut buffer = Vec::new();
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut cut = false;
    let mut blocked = None;
    let mut saw_data = false;
    let mut complete = false;
    loop {
        super::jobs::checkpoint()?;
        let chunk = tokio::select! {
            result = response.chunk() => result.map_err(|_| "CONNECTION_LOST: Provider stream interrupted; retry manually")?,
            _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
        };
        let Some(chunk) = chunk else { break };
        buffer.extend_from_slice(&chunk);
        if buffer.len() > 8 * 1024 * 1024 || text.len() > 8 * 1024 * 1024 {
            return Err("Provider response exceeds 8 MB".into());
        }
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            let line = String::from_utf8(buffer.drain(..=end).collect())
                .map_err(|_| "Invalid provider text")?;
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                complete = true;
                continue;
            }
            let item: serde_json::Value =
                serde_json::from_str(data).map_err(|_| "Invalid provider stream")?;
            if let Some(error) = item.get("error") {
                let detail = error
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Provider reported an error while streaming");
                return Err(format!("PROVIDER_ERROR: {detail}"));
            }
            saw_data = true;
            cut |= stopped_at_limit(&item);
            blocked = blocked.or_else(|| google_block(&item));
            let (chunk_text, chunk_calls) = parse_gemini_body(&item);
            if !chunk_text.is_empty() {
                text.push_str(&chunk_text);
                if let Some(callback) = callback {
                    *shown = true;
                    callback(&text);
                }
            }
            calls.extend(chunk_calls);
            if item
                .pointer("/candidates/0/finishReason")
                .and_then(|v| v.as_str())
                .is_some()
            {
                complete = true;
            }
        }
    }
    if let Some(reason) = blocked.filter(|_| text.trim().is_empty() && calls.is_empty()) {
        return Err(reason);
    }
    if !saw_data || (!complete && calls.is_empty() && text.trim().is_empty()) {
        return Err("CONNECTION_LOST: Provider stream ended before a complete response; retry manually".into());
    }
    let answer = finished(&text, &calls, cut)?;
    if answer.text != text {
        if let Some(callback) = callback {
            callback(&answer.text);
        }
    }
    Ok(answer)
}

async fn google_native_exchange(
    client: &reqwest::Client,
    endpoints: &[String],
    key: &str,
    payload: &serde_json::Value,
    callback: Option<&(dyn Fn(&str) + Send + Sync)>,
    call: &mut Call<'_>,
) -> Result<Completion, String> {
    call.set_size((payload.to_string().len() / 4) as u32);
    google_exchange(client, endpoints, key, payload, callback, call)
        .await
        .map_err(|error| redact(error, key))
}

async fn google_exchange(
    client: &reqwest::Client,
    endpoints: &[String],
    key: &str,
    payload: &serde_json::Value,
    callback: Option<&(dyn Fn(&str) + Send + Sync)>,
    call: &mut Call<'_>,
) -> Result<Completion, String> {
    let mut payload = payload.clone();
    let mut lowered = false;
    let memory = super::blocks::hash(&format!(
        "{}\0{key}",
        endpoints.first().map(|url| url_origin(url)).unwrap_or_default()
    ));
    let mut order: Vec<&String> = endpoints.iter().collect();
    if let Some(origin) = google_addresses().get(&memory) {
        order.sort_by_key(|url| url_origin(url) != *origin);
    }
    let mut first_error: Option<String> = None;
    let mut index = 0;
    while let Some(&endpoint) = order.get(index) {
        let stream_requested = endpoint.contains("streamGenerateContent");
        let url = append_google_key(endpoint.clone(), key);
        let build = || {
            let request = client.post(&url).header("content-type", "application/json");
            let request = if google_api_key_style(key) {
                request.header("x-goog-api-key", key)
            } else if key.is_empty() {
                request
            } else {
                request.bearer_auth(key)
            };
            request.json(&payload)
        };
        let response = match call.send(build, |_| false).await {
            Ok(Reply::Ok(response)) => response,
            Ok(Reply::Failed { status, body, .. }) => {
                let asked = payload["generationConfig"]["maxOutputTokens"].as_u64().unwrap_or(0) as u32;
                if let Some(next) = provider_limits::lower_allowance(&body, asked).filter(|_| status == 400 && !lowered) {
                    lowered = true;
                    payload["generationConfig"]["maxOutputTokens"] = serde_json::json!(next);
                    continue;
                }
                let error = status_error(status, &body);
                if let Some(first) = first_error.take() {
                    // The first answer explains more, unless this address
                    // has the key and is only busy.
                    let busy = status.as_u16() == 429 || status.is_server_error();
                    return Err(if busy { error } else { first });
                }
                if index + 1 < order.len() && belongs_elsewhere(status.as_u16(), &body) {
                    first_error = Some(error);
                    index += 1;
                    continue;
                }
                return Err(error);
            }
            // A limit is this address saying that the key belongs to it.
            Err(error) => {
                return Err(match first_error {
                    Some(first) if !provider_limits::is_too_large(&error) && !error.starts_with("RATE_LIMITED:") && !error.to_lowercase().contains("cancel") && error != "Vault changed" => first,
                    _ => error,
                })
            }
        };
        google_addresses().insert(memory.clone(), url_origin(endpoint));
        let read = if stream_requested {
            let mut shown = false;
            match read_google_stream(response, callback, &mut shown).await {
                Err(error) if !shown => Err(error),
                other => return other,
            }
        } else {
            polled(response.json::<serde_json::Value>()).await.and_then(|body| {
                let (text, calls) = parse_gemini_body(&body);
                if let Some(reason) = google_block(&body).filter(|_| text.trim().is_empty() && calls.is_empty()) {
                    return Err(reason);
                }
                let answer = finished(&text, &calls, stopped_at_limit(&body))?;
                if let Some(callback) = callback {
                    callback(&answer.text);
                }
                Ok(answer)
            })
        };
        match read {
            // Lost before any answer text: ask this address again.
            Err(error) if error.starts_with("CONNECTION_LOST:") && call.retry_fault(None).await? => continue,
            other => return other,
        }
    }
    Err(first_error.unwrap_or_else(|| "Configure an AI provider first".into()))
}

// ---------------------------------------------------------------------------
// OpenRouter attribution + 429 resilience
// ---------------------------------------------------------------------------

/// OpenRouter app attribution headers required for every request that targets
/// OpenRouter (by provider ID or by `openrouter.ai` host).
pub(crate) const OPENROUTER_HTTP_REFERER: &str = "https://prismnotes.app";
pub(crate) const OPENROUTER_X_TITLE: &str = "Prism";
/// OpenRouter's built-in auto-free router model.
pub(crate) const OPENROUTER_AUTO_FREE_MODEL: &str = "openrouter/free";
pub(crate) const OPENROUTER_DAILY_LIMIT_ERROR: &str = "RATE_LIMITED: OpenRouter daily free limit reached (50 free requests/day on accounts under $10 credit; resets at midnight UTC). Switch to local Qwen 3.5 or another provider in Settings → AI assistant.";
pub(crate) const OPENROUTER_CONGESTED_ERROR: &str = "RATE_LIMITED: OpenRouter free models are temporarily congested upstream (429). Retry shortly, pick openrouter/free, or switch to local Qwen 3.5.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenRouter429Kind {
    /// The account exhausted its daily free-model allowance; retrying today
    /// cannot succeed.
    DailyQuotaLimit,
    /// A free upstream provider is temporarily rate-limiting; a short delay
    /// and/or the `openrouter/free` router can succeed.
    UpstreamCongested,
}

/// Distinguishes OpenRouter's daily free cap from transient upstream 429s.
pub(crate) fn classify_openrouter_429(body: &str) -> OpenRouter429Kind {
    let lower = body.to_ascii_lowercase();
    const DAILY_MARKERS: [&str; 4] = [
        "free-models-per-day",
        "daily limit",
        "credits",
        "add 10 credits",
    ];
    if DAILY_MARKERS.iter().any(|needle| lower.contains(needle)) {
        OpenRouter429Kind::DailyQuotaLimit
    } else {
        OpenRouter429Kind::UpstreamCongested
    }
}

/// Parses `Retry-After` seconds, clamped to `1..=4` so a chat turn never
/// stalls for an unbounded upstream backoff.
pub(crate) fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|seconds| seconds.clamp(1, 4))
}

/// True when a request targets OpenRouter either by provider ID or by URL host.
pub(crate) fn is_openrouter_request(provider: &str, url: &str) -> bool {
    provider.trim().eq_ignore_ascii_case("openrouter")
        || reqwest::Url::parse(url)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| host.contains("openrouter.ai"))
}

/// True for OpenRouter's free routing models that support the fallback field
/// and the smart 429 retry policy: `*:free` or `openrouter/free`.
pub(crate) fn is_openrouter_free_model(model_name: &str) -> bool {
    let trimmed = model_name.trim();
    trimmed.ends_with(":free") || trimmed == OPENROUTER_AUTO_FREE_MODEL
}

/// Adds OpenRouter attribution headers to every OpenRouter request.
pub(crate) fn apply_openrouter_headers(
    request: reqwest::RequestBuilder,
    provider: &str,
    url: &str,
) -> reqwest::RequestBuilder {
    if is_openrouter_request(provider, url) {
        request
            .header("HTTP-Referer", OPENROUTER_HTTP_REFERER)
            .header("X-Title", OPENROUTER_X_TITLE)
    } else {
        request
    }
}

/// Adds OpenRouter's native fallback routing field for `:free` models so a
/// rate-limited primary upstream transparently routes to `openrouter/free`.
pub(crate) fn apply_openrouter_free_fallback(
    payload: &mut serde_json::Value,
    is_openrouter: bool,
    model_name: &str,
) {
    if is_openrouter && model_name.ends_with(":free") {
        payload["models"] = serde_json::json!([model_name, OPENROUTER_AUTO_FREE_MODEL]);
    }
}

// ---------------------------------------------------------------------------
// Kilo AI Gateway free routing + attribution hygiene
// ---------------------------------------------------------------------------

/// Kilo AI Gateway's built-in auto-free router model.
pub(crate) const KILO_AUTO_FREE_MODEL: &str = "kilo-auto/free";
pub(crate) const KILO_CONGESTED_ERROR: &str = "RATE_LIMITED: Kilo AI Gateway free models are temporarily congested upstream (429). Retry shortly, pick kilo-auto/free, or switch to local Qwen 3.5.";
pub(crate) const KILO_QUOTA_ERROR: &str = "RATE_LIMITED: Kilo AI Gateway free-model limit reached (429). Retry later, pick kilo-auto/free, or switch to local Qwen 3.5.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kilo429Action {
    /// Transient upstream congestion: wait briefly and retry through
    /// `kilo-auto/free` (one retry only).
    RetryAutoFree,
    /// The single fallback retry also hit upstream congestion.
    Congested,
    /// Hard quota/credit/allowance limit; retrying cannot succeed.
    QuotaLimit,
    /// Not a Kilo free-eligible model.
    NoFallback,
}

/// True when a request targets Kilo AI Gateway by provider ID (including the
/// legacy `kilocode` alias) or by `kilo.ai` host.
pub(crate) fn is_kilo_request(provider: &str, url: &str) -> bool {
    provider.trim().eq_ignore_ascii_case("kilo")
        || provider.trim().eq_ignore_ascii_case("kilocode")
        || reqwest::Url::parse(url)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| host == "kilo.ai" || host.ends_with(".kilo.ai"))
}

/// Kilo free-eligible models are `*:free` and `kilo-auto/free` itself.
pub(crate) fn is_kilo_free_model(model_name: &str) -> bool {
    let trimmed = model_name.trim();
    trimmed.ends_with(":free") || trimmed == KILO_AUTO_FREE_MODEL
}

/// Classifies a Kilo AI Gateway HTTP 429 for free models, mirroring the
/// OpenRouter free-router policy. Transient upstream congestion gets exactly
/// one retry via `kilo-auto/free`; hard allowance limits fail immediately.
pub(crate) fn classify_kilo_429(
    model_name: &str,
    already_retried: bool,
    body: &str,
) -> Kilo429Action {
    if !is_kilo_free_model(model_name) {
        return Kilo429Action::NoFallback;
    }
    match classify_openrouter_429(body) {
        OpenRouter429Kind::DailyQuotaLimit => Kilo429Action::QuotaLimit,
        OpenRouter429Kind::UpstreamCongested => {
            if already_retried {
                Kilo429Action::Congested
            } else {
                Kilo429Action::RetryAutoFree
            }
        }
    }
}

/// Applies provider-specific attribution headers. Kilo AI Gateway requests
/// never carry OpenRouter attribution headers, even if a custom base URL
/// overlaps an OpenRouter host; fresh request builders are used on every retry
/// so no stale attribution headers leak onto the fallback request.
pub(crate) fn apply_provider_attribution_headers(
    request: reqwest::RequestBuilder,
    provider: &str,
    url: &str,
) -> reqwest::RequestBuilder {
    if is_kilo_request(provider, url) {
        request
    } else {
        apply_openrouter_headers(request, provider, url)
    }
}

// ---------------------------------------------------------------------------
// OpenAI (Sign in with ChatGPT) OAuth error handling
// ---------------------------------------------------------------------------

/// True for OpenAI requests authenticated with Sign in with ChatGPT OAuth.
pub(crate) fn is_openai_oauth_request(provider: &str, auth_mode: &str) -> bool {
    provider.trim().eq_ignore_ascii_case("openai")
        && auth_mode.trim().eq_ignore_ascii_case("oauth")
}

/// HTTP statuses OpenAI uses for ChatGPT plan/usage/allowance restrictions.
pub(crate) fn is_openai_plan_limit_status(status: u16) -> bool {
    matches!(status, 402 | 403 | 429)
}

/// Actionable error for OpenAI plan/allowance rejections, naming the eligible
/// ChatGPT plans and the keyless/free alternatives.
pub(crate) fn openai_plan_limit_error(status: u16, body: &str) -> String {
    let detail = provider_detail(body);
    let guidance = "The connected ChatGPT Plus, Pro, Go, or Business plan or usage allowance does not cover this request. Switch to Kilo AI Gateway (kilo-auto/free), OpenRouter (openrouter/free), or local Qwen 3.5.";
    match detail {
        Some(detail) => format!("RATE_LIMITED: OpenAI rejected this request ({status}): {detail}. {guidance}"),
        None => format!("RATE_LIMITED: OpenAI rejected this request ({status}). {guidance}"),
    }
}

/// Waits for `total` while still observing job cancellation checkpoints.
async fn wait_while_polling_checkpoint(total: Duration) -> Result<(), String> {
    let started = Instant::now();
    loop {
        super::jobs::checkpoint()?;
        let elapsed = started.elapsed();
        if elapsed >= total {
            return Ok(());
        }
        tokio::time::sleep((total - elapsed).min(Duration::from_millis(100))).await;
    }
}

/// Reads an Anthropic or OpenAI-compatible event stream. `shown` is set once
/// answer text has gone out.
async fn read_chat_stream(
    mut response: reqwest::Response,
    is_anthropic: bool,
    phase: &impl Fn(&str),
    callback: &(dyn Fn(&str) + Send + Sync),
    shown: &mut bool,
) -> Result<Completion, String> {
    let mut buffer = Vec::new();
    let mut text = String::new();
    let mut cut = false;
    let mut complete = false;
    let mut first_chunk = true;
    let mut tool_accums: Vec<StreamToolCall> = Vec::new();
    loop {
        super::jobs::checkpoint()?;
        let chunk = tokio::select! {
            result = response.chunk() => result.map_err(|_| "CONNECTION_LOST: Provider stream interrupted; retry manually")?,
            _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
        };
        let Some(chunk) = chunk else { break };
        if first_chunk {
            phase("Reading response");
            first_chunk = false;
        }
        buffer.extend_from_slice(&chunk);
        if buffer.len() > 8 * 1024 * 1024 || text.len() > 8 * 1024 * 1024 {
            return Err("Provider response exceeds 8 MB".into());
        }
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            let line = String::from_utf8(buffer.drain(..=end).collect())
                .map_err(|_| "Invalid provider text")?;
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                complete = true;
                continue;
            }
            let item: serde_json::Value =
                serde_json::from_str(data).map_err(|_| "Invalid provider stream")?;
            if let Some(error) = item.get("error") {
                let detail = error
                    .get("message")
                    .and_then(|message| message.as_str())
                    .unwrap_or("Provider reported an error while streaming");
                return Err(format!("PROVIDER_ERROR: {detail}"));
            }
            cut |= stopped_at_limit(&item);
            let delta = if is_anthropic {
                accumulate_anthropic_stream_tool_calls(&mut tool_accums, &item);
                if item["type"] == "message_stop" {
                    complete = true;
                }
                item["delta"]["text"].as_str()
            } else {
                let delta = &item["choices"][0]["delta"];
                accumulate_openai_stream_tool_calls(&mut tool_accums, delta);
                if !item["choices"][0]["finish_reason"].is_null() {
                    complete = true;
                }
                delta["content"].as_str()
            };
            if let Some(delta) = delta {
                text.push_str(delta);
                *shown |= !text.is_empty();
                callback(&text);
            }
        }
    }
    let calls = finalize_stream_tool_calls(&tool_accums);
    if !complete || (!cut && text.trim().is_empty() && calls.is_empty()) {
        return Err("CONNECTION_LOST: Provider stream ended before a complete response; retry manually".into());
    }
    let answer = finished(&text, &calls, cut)?;
    if answer.text != text {
        callback(&answer.text);
    }
    Ok(answer)
}

fn apply_model_auth(
    request: reqwest::RequestBuilder,
    is_anthropic: bool,
    provider: &str,
    key: &str,
) -> reqwest::RequestBuilder {
    if is_anthropic {
        request
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", key)
    } else if provider == "google" {
        if key.is_empty() {
            request
        } else if google_api_key_style(key) {
            request.bearer_auth(key).header("x-goog-api-key", key)
        } else {
            request.bearer_auth(key)
        }
    } else if !key.is_empty() {
        request.bearer_auth(key)
    } else {
        request
    }
}

async fn execute_inner(app: &tauri::AppHandle, request: ModelRequest, callback: Option<&(dyn Fn(&str) + Send + Sync)>, on_wait: Option<&Report<'_>>) -> Result<Completion, String> {
    if !["CHAT", "SUMMARIZE", "TAG", "FORMAT", "CLASSIFY", "LINK_SUGGEST", "AI_SCAN", "RESEARCH"].contains(&request.task.as_str()) {
        return Err("Model capability is not available for this task".into());
    }
    let task = request.task.clone();
    let request_id = request.request_id.clone();
    let vault_path = request.vault_path.clone();
    let session_id = request.session_id.clone();
    // Registration precedes authorization so a cancel issued while the user is
    // deciding is retained; the request timer below still starts afterwards.
    let cancel = request_id.as_deref().map(CancelRegistration::register);
    let cfg = crate::config::load_runtime_config(app).ok_or("Configure an AI provider first")?;
    let model = resolve_model_config(request.provider_id.as_deref(), &task, &cfg.models, &cfg.omni_route)?;
    let provider_lower = model.provider.trim().to_ascii_lowercase();
    let base_url_lower = model.base_url.trim().to_ascii_lowercase();
    let is_prism_local = provider_lower == crate::local_llm::PROVIDER_ID
        || crate::local_llm::is_sentinel_base_url(&model.base_url);
    // Legacy local Qwen configurations saved as an Ollama provider on a stale
    // loopback port are transparently upgraded to the managed server.
    let is_stale_ollama_qwen = provider_lower == "ollama"
        && (base_url_lower.starts_with("http://127.0.0.1:")
            || base_url_lower.starts_with("http://localhost:"))
        && crate::local_llm::tier_for_model_or_id(&model.model)
            .is_some_and(|tier| crate::local_llm::tier_is_installed(app, tier));
    let uses_managed_local = is_prism_local || is_stale_ollama_qwen;
    let grant_scope = approval_scope_for_request(&request).or_else(|| {
        let provider = model.provider.trim();
        (!provider.is_empty()).then(|| format!("provider:{provider}"))
    });
    let tools = request
        .tools
        .as_ref()
        .map(normalize_tools)
        .unwrap_or_default();
    let max_output_tokens = request.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    // Lowered once if the provider refuses it as too high.
    let allowance = std::cell::Cell::new(max_output_tokens);
    let mut lowered_allowance = false;
    let mut messages = request.messages;
    if messages
        .iter()
        .any(|m| !["system", "user", "assistant"].contains(&m.role.as_str()))
    {
        return Err("Invalid message role".into());
    }
    if model.inject_user_profile && !model.user_profile.trim().is_empty() {
        messages.insert(
            0,
            Message {
                role: "system".into(),
                content: format!("User profile:\n{}", model.user_profile),
            },
        );
    }
    // First-class prism-local: resolve (and auto-start) the managed loopback
    // endpoint before building the HTTP URL. The sentinel never reaches HTTP.
    let mut resolved_model_name = model.model.clone();
    let mut local_endpoint: Option<String> = None;
    if uses_managed_local {
        let requested = model.model.trim();
        let requested = if requested.is_empty() {
            None
        } else {
            Some(requested)
        };
        let (endpoint, model_id) =
            crate::local_llm::ensure_started_for_tier(app, requested).await?;
        resolved_model_name = model_id;
        local_endpoint = Some(endpoint);
    }
    if local_endpoint.is_none() && (model.base_url.is_empty() || model.model.is_empty()) {
        return Err("Configure an AI provider and model first".into());
    }
    let is_anthropic = provider_lower == "anthropic";
    let is_google = provider_lower == "google";
    let base = match &local_endpoint {
        Some(endpoint) => endpoint.trim_end_matches('/').to_string(),
        None => {
            let mut base = model.base_url.trim_end_matches('/').to_string();
            if !base.ends_with("/v1") && is_anthropic {
                base.push_str("/v1");
            }
            base
        }
    };
    let url = if is_anthropic {
        format!("{base}/messages")
    } else {
        format!("{base}/chat/completions")
    };
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Invalid provider URL")?;
    if !["https", "http"].contains(&parsed.scheme())
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Invalid provider URL".into());
    }
    let mut key = crate::config::provider_key_async(model).await?;
    let google_key_is_aq = is_google && key.starts_with("AQ.");
    let google_native = is_google
        && (!tools.is_empty()
            || google_key_is_aq
            || model.base_url.to_lowercase().contains("aiplatform.googleapis.com"));
    let model_name = if is_google {
        google_model_name(&model.model)
    } else {
        resolved_model_name
    };
    let is_openrouter = is_openrouter_request(&model.provider, &url);
    let is_kilo = is_kilo_request(&model.provider, &url);
    let is_openai_oauth = is_openai_oauth_request(&model.provider, &model.auth_mode)
        && !model.credential_ref.trim().is_empty();
    let build_openai_payload = |model_name: &str, with_tools: bool| -> serde_json::Value {
        let mut payload = if is_anthropic {
            let system = messages
                .iter()
                .filter(|m| m.role == "system")
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            serde_json::json!({"model":model_name,"system":system,"messages":messages.iter().filter(|m|m.role!="system").collect::<Vec<_>>(),"max_tokens":allowance.get(),"temperature":model.temperature})
        } else {
            serde_json::json!({"model":model_name,"messages":&messages,"temperature":model.temperature})
        };
        if callback.is_some() {
            payload["stream"] = serde_json::json!(true);
        }
        // OpenRouter's native fallback routing: if the primary `:free` upstream
        // is unavailable, route to another available free model.
        apply_openrouter_free_fallback(&mut payload, is_openrouter, model_name);
        if with_tools && !tools.is_empty() {
            payload["tools"] = if is_anthropic {
                anthropic_tools_payload(&tools)
            } else {
                openai_tools_payload(&tools)
            };
        }
        payload
    };
    let google_payload = if google_native {
        Some(google_native_payload(&messages, &tools, model.temperature, max_output_tokens))
    } else {
        None
    };
    let mut destination = parsed.origin().ascii_serialization();
    if google_native && google_key_is_aq {
        let endpoints = google_native_endpoints(
            &model.base_url,
            &model_name,
            callback.is_some(),
            google_key_is_aq,
        );
        if endpoints.iter().any(|endpoint| endpoint.contains("aiplatform.googleapis.com")) {
            destination.push_str(", https://aiplatform.googleapis.com");
        }
    }
    let auth_payload = google_payload
        .as_ref()
        .map(serde_json::Value::to_string)
        .unwrap_or_else(|| build_openai_payload(&model_name, !tools.is_empty()).to_string());
    authorize_async_granted(
        app,
        &destination,
        &task,
        &auth_payload,
        is_local_model_url(&parsed, &model.provider),
        cfg.models.routes.contains_key(&task),
        grant_scope.as_deref(),
    )
    .await?;
    // The consent wait above is deliberately excluded from the request deadline.
    let timeout = cfg.models.request_timeout();
    let runtime = app.state::<super::KnowledgeRuntime>();
    let client = runtime.http.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .expect("Rustls HTTP client initialization")
    });
    let phase = |label: &str| {
        emit_phase(
            app,
            vault_path.as_deref(),
            session_id.as_deref(),
            request_id.as_deref(),
            label,
        )
    };
    // Chat and one-off requests wait briefly, jobs for longer.
    let interactive = match super::jobs::active_kind() {
        Some(kind) => matches!(kind.as_str(), "MODEL" | "STUDY_CHAT"),
        None => task != "RESEARCH",
    };
    let report = |message: Option<&str>| match on_wait {
        Some(report) => report(message),
        None => phase(message.unwrap_or("Waiting for model")),
    };
    let clock = WaitClock::default();
    let address = if is_google { google_native_base(&model.base_url) } else { base.clone() };
    let mut provider_call = Call::new(
        Limiter::global(),
        provider_limits::gate_key(&address, &key, &model_name),
        provider_limits::display_name(&model.provider),
        interactive,
        &clock,
        &report,
    );
    let secret = key.clone();
    let exchange = async {
        phase("Contacting provider");
        if let (true, Some(payload)) = (google_native, google_payload.as_ref()) {
            let endpoints = google_native_endpoints(
                &model.base_url,
                &model_name,
                callback.is_some(),
                google_key_is_aq,
            );
            phase("Waiting for model");
            match google_native_exchange(client, &endpoints, &key, payload, callback, &mut provider_call).await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    // Gemma/some Vertex routes reject function declarations; fall
                    // back to a plain text request instead of failing the turn.
                    let lower = error.to_lowercase();
                    let tools_rejected = !tools.is_empty()
                        && (lower.contains("tool")
                            || lower.contains("function")
                            || lower.contains("unsupported parameter")
                            || lower.contains("unknown field"));
                    if tools_rejected {
                        let plain = google_native_payload(&messages, &[], model.temperature, max_output_tokens);
                        return google_native_exchange(client, &endpoints, &key, &plain, callback, &mut provider_call)
                            .await;
                    }
                    return Err(error);
                }
            }
        }
        let mut with_tools = !tools.is_empty();
        let mut active_model = model_name.clone();
        let mut retried_openrouter_429 = false;
        let mut retried_kilo_429 = false;
        let mut retried_openai_auth = false;
        loop {
            let payload = build_openai_payload(&active_model, with_tools);
            let build = || {
                apply_provider_attribution_headers(
                    apply_model_auth(client.post(&url), is_anthropic, &model.provider, &key),
                    &model.provider,
                    &url,
                )
                .json(&payload)
            };
            // Answered by this path's own rules: the free routers, and plan
            // limits of a ChatGPT sign-in.
            let free_router = (is_openrouter && is_openrouter_free_model(&active_model))
                || (is_kilo && is_kilo_free_model(&active_model));
            let leave = |status: u16| {
                (free_router && status == 429) || (is_openai_oauth && is_openai_plan_limit_status(status))
            };
            provider_call.set_size((payload.to_string().len() / 4) as u32);
            let reply = provider_call.send(build, leave).await?;
            let (status, mut response, detail, retry_after) = match reply {
                Reply::Ok(response) => (response.status(), Some(response), String::new(), None),
                Reply::Failed { status, body, retry_after } => (status, None, body, retry_after),
            };
            if !status.is_success() {
                if is_openai_oauth
                    && status == reqwest::StatusCode::UNAUTHORIZED
                    && !retried_openai_auth
                {
                    retried_openai_auth = true;
                    match crate::auth::force_refresh_credential_async(&model.credential_ref).await {
                        Ok(refreshed) => {
                            key = refreshed;
                            continue;
                        }
                        Err(refresh_error) => {
                            return Err(format!(
                                "AUTHENTICATION: OpenAI rejected the ChatGPT sign-in token and it could not be refreshed ({refresh_error}). Sign in with ChatGPT again or switch to Kilo AI Gateway (kilo-auto/free), OpenRouter (openrouter/free), or local Qwen 3.5."
                            ));
                        }
                    }
                }
                if is_openai_oauth && is_openai_plan_limit_status(status.as_u16()) {
                    return Err(openai_plan_limit_error(status.as_u16(), &detail));
                }
                if is_anthropic && status == reqwest::StatusCode::BAD_REQUEST && !lowered_allowance {
                    if let Some(next) = provider_limits::lower_allowance(&detail, allowance.get()) {
                        lowered_allowance = true;
                        allowance.set(next);
                        continue;
                    }
                }
                if with_tools && tools_unsupported(status, &detail) {
                    // Provider/model does not accept native tools; fall back to
                    // the existing text protocol without re-sending an error.
                    with_tools = false;
                    continue;
                }
                if is_openrouter
                    && status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    && is_openrouter_free_model(&active_model)
                {
                    match classify_openrouter_429(&detail) {
                        OpenRouter429Kind::DailyQuotaLimit => {
                            return Err(OPENROUTER_DAILY_LIMIT_ERROR.into());
                        }
                        OpenRouter429Kind::UpstreamCongested => {
                            if !retried_openrouter_429 {
                                retried_openrouter_429 = true;
                                let wait = retry_after
                                    .map(Duration::from_secs)
                                    .unwrap_or(Duration::from_millis(1500));
                                wait_while_polling_checkpoint(wait).await?;
                                if active_model != OPENROUTER_AUTO_FREE_MODEL {
                                    active_model = OPENROUTER_AUTO_FREE_MODEL.to_string();
                                }
                                continue;
                            }
                            return Err(OPENROUTER_CONGESTED_ERROR.into());
                        }
                    }
                }
                if is_kilo && status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    match classify_kilo_429(&active_model, retried_kilo_429, &detail) {
                        Kilo429Action::RetryAutoFree => {
                            retried_kilo_429 = true;
                            let wait = retry_after
                                .map(Duration::from_secs)
                                .unwrap_or(Duration::from_millis(1500));
                            wait_while_polling_checkpoint(wait).await?;
                            active_model = KILO_AUTO_FREE_MODEL.to_string();
                            continue;
                        }
                        Kilo429Action::Congested => {
                            return Err(KILO_CONGESTED_ERROR.into());
                        }
                        Kilo429Action::QuotaLimit => {
                            return Err(KILO_QUOTA_ERROR.into());
                        }
                        Kilo429Action::NoFallback => {}
                    }
                }
                return Err(status_error(status, &detail));
            }
            let Some(response) = response.take() else {
                return Err(status_error(status, &detail));
            };
            phase("Waiting for model");
            let is_event_stream = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("text/event-stream");
            let read = match callback {
                Some(callback) if is_event_stream => {
                    let mut shown = false;
                    match read_chat_stream(response, is_anthropic, &phase, callback, &mut shown).await {
                        Err(error) if !shown => Err(error),
                        other => return other,
                    }
                }
                _ => {
                    phase("Reading response");
                    polled(response.json::<serde_json::Value>()).await.and_then(|body| {
                        let answer = finished(
                            &extract_response_text(&body).unwrap_or_default(),
                            &parse_native_tool_calls(&body),
                            stopped_at_limit(&body),
                        )?;
                        if let Some(callback) = callback {
                            callback(&answer.text);
                        }
                        Ok(answer)
                    })
                }
            };
            match read {
                // Lost before any answer text: ask again.
                Err(error)
                    if error.starts_with("CONNECTION_LOST:")
                        && provider_call.retry_fault(None).await? => continue,
                other => return other,
            }
        }
    };
    // The deadline does not count the waiting for a provider's limit.
    let operation = async {
        let result = match timeout {
            Some(limit) => match provider_limits::within(limit, &clock, exchange).await {
                Some(result) => result,
                None => Err(format!(
                    "TIMEOUT: The AI request timed out after {} seconds",
                    limit.as_secs()
                )),
            },
            None => exchange.await,
        };
        result.map_err(|error| redact(error, &secret))
    };
    match &cancel {
        Some(cancel) => tokio::select! {
            biased;
            _ = cancel.notify.notified() => Err("CANCELLED: Operation cancelled".into()),
            result = operation => result,
        },
        None => operation.await,
    }
}

/// Which model the study tools ask, to tell one run from another.
pub(crate) fn model_identity(app: &tauri::AppHandle) -> String {
    let Some(cfg) = crate::config::load_runtime_config(app) else {
        return String::new();
    };
    resolve_model_config(None, "CHAT", &cfg.models, &cfg.omni_route)
        .map(|model| format!("{}\0{}\0{}\0{}", model.provider, model.base_url, model.model, model.temperature))
        .unwrap_or_default()
}

/// Resolve a conversation's saved profile ID separately from the provider
/// name stored in the global assistant configuration. `Some("")` is the
/// explicit Default model selection and must use `default`, even if a task
/// route exists; `None` inherits the configured task route.
fn resolve_model_config<'a>(
    provider_id: Option<&'a str>,
    task: &str,
    settings: &'a ModelSettings,
    default: &'a crate::config::OmniRouteConfig,
) -> Result<&'a crate::config::OmniRouteConfig, String> {
    let route = provider_id
        .filter(|id| !id.is_empty())
        .or_else(|| if provider_id.is_none() { settings.routes.get(task).map(String::as_str) } else { None });
    if let Some(id) = route {
        if let Some(profile) = settings.providers.iter().find(|profile| profile.id == id) {
            if !profile.capabilities.iter().any(|capability| capability == "generation") {
                return Err("Selected model does not support generation".into());
            }
            return Ok(&profile.config);
        }
        if id != "configured" && id != default.model {
            return Err("Selected provider unavailable".into());
        }
    }
    Ok(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn google_ask(endpoints: &[String], key: &str) -> Result<String, String> {
        let payload = serde_json::json!({"contents":[]});
        let clock = WaitClock::default();
        let report = |_: Option<&str>| {};
        let gate = provider_limits::gate_key(&endpoints[0], key, "m");
        let limiter = Limiter::quick();
        let mut call = Call::new(&limiter, gate, "Google", true, &clock, &report);
        tauri::async_runtime::block_on(google_native_exchange(
            &reqwest::Client::new(), endpoints, key, &payload, None, &mut call,
        ))
        .map(|answer| answer.text)
    }

    const GOOGLE_429: &str = r#"{"error":{"code":429,"message":"You exceeded your current quota. Please retry in 0.3s.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaMetric":"generativelanguage.googleapis.com/generate_content_free_tier_requests","quotaId":"GenerateRequestsPerMinutePerProjectPerModel-FreeTier","quotaDimensions":{"model":"gemini-3.5-flash-lite","location":"global"},"quotaValue":"15"}]},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"0.3s"}]}}"#;
    const GOOGLE_OK: &str = r#"{"candidates":[{"content":{"parts":[{"text":"hello"}]},"finishReason":"STOP"}]}"#;
    const VERTEX_403: &str = r#"{"error":{"code":403,"message":"Agent Platform API has not been used in project 1 before or it is disabled.","status":"PERMISSION_DENIED"}}"#;

    fn endpoint(fake: &crate::knowledge::fake_provider::Fake) -> String {
        format!("{}/v1beta/models/m:generateContent", fake.url)
    }

    #[test]
    fn a_google_limit_is_waited_out_and_never_sent_to_the_other_address() {
        use crate::knowledge::fake_provider::{json, Fake};
        let studio = Fake::new(vec![json(429, GOOGLE_429), json(200, GOOGLE_OK)]);
        let vertex = Fake::new(vec![json(403, VERTEX_403)]);
        let answer = google_ask(&[endpoint(&studio), endpoint(&vertex)], "AQ.limit-test");
        assert_eq!(answer, Ok("hello".into()));
        assert_eq!((studio.calls(), vertex.calls()), (2, 0));
    }

    #[test]
    fn the_second_google_address_is_only_for_a_key_that_belongs_there() {
        use crate::knowledge::fake_provider::{json, Answer, Fake};
        // Server faults and lost connections stay with the first address.
        for first in [json(500, "{}"), Answer::Drop] {
            let studio = Fake::new(vec![first]);
            let vertex = Fake::new(vec![json(200, GOOGLE_OK)]);
            assert!(google_ask(&[endpoint(&studio), endpoint(&vertex)], "AQ.fault-test").is_err());
            assert_eq!(vertex.calls(), 0);
        }
        // Both refuse: the first answer is the one that explains it.
        let studio = Fake::new(vec![json(404, r#"{"error":{"message":"model m is not found"}}"#)]);
        let vertex = Fake::new(vec![json(403, VERTEX_403)]);
        let error = google_ask(&[endpoint(&studio), endpoint(&vertex)], "AQ.both-test").unwrap_err();
        assert!(error.starts_with("MODEL_OR_ENDPOINT_MISSING:"), "{error}");
        assert_eq!(vertex.calls(), 1);
    }

    #[test]
    fn the_google_address_that_worked_is_asked_first_afterwards() {
        use crate::knowledge::fake_provider::{json, Fake};
        let studio = Fake::new(vec![json(403, VERTEX_403)]);
        let vertex = Fake::new(vec![json(200, GOOGLE_OK)]);
        let endpoints = [endpoint(&studio), endpoint(&vertex)];
        for _ in 0..2 {
            assert_eq!(google_ask(&endpoints, "AQ.memory-test"), Ok("hello".into()));
        }
        assert_eq!((studio.calls(), vertex.calls()), (1, 2));
    }

    #[test]
    fn no_error_text_carries_the_key() {
        use crate::knowledge::fake_provider::{json, Fake};
        let key = "AQ.very-secret+key";
        let echo = format!(r#"{{"error":{{"message":"bad request for ?key={} with {key}"}}}}"#, urlencoding::encode(key));
        for status in [400, 401] {
            let studio = Fake::new(vec![json(status, echo.clone())]);
            let error = google_ask(&[endpoint(&studio)], key).unwrap_err();
            assert!(!error.contains("very-secret"), "{error}");
        }
    }

    #[test]
    fn an_answer_cut_at_the_output_limit_is_known_for_every_provider() {
        use crate::knowledge::fake_provider::{json, Answer, Fake};
        for (body, cut) in [
            (r#"{"candidates":[{"finishReason":"MAX_TOKENS"}]}"#, true),
            (r#"{"choices":[{"finish_reason":"length"}]}"#, true),
            (r#"{"stop_reason":"max_tokens"}"#, true),
            (r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#, true),
            (r#"{"choices":[{"finish_reason":"stop"}],"stop_reason":"end_turn"}"#, false),
        ] {
            assert_eq!(stopped_at_limit(&serde_json::from_str(body).unwrap()), cut, "{body}");
        }
        // A tool call of a cut answer is left out.
        let call = ToolCall { tool: "create_note".into(), input: serde_json::json!({}) };
        assert_eq!(finished("half", &[call.clone()], true).unwrap(), Completion { text: "half".into(), cut: true });
        assert_eq!(finished("", &[call], true).unwrap_err(), provider_limits::CUT_OFF);
        assert!(Completion { text: "{}".into(), cut: true }.complete().is_err());

        // Streams.
        let sse = |body: &str| Answer::Reply(200, vec![("content-type".into(), "text/event-stream".into())], body.into());
        let google = Fake::new(vec![sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"half\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n")]);
        let openai = Fake::new(vec![sse("data: {\"choices\":[{\"delta\":{\"content\":\"half\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n")]);
        let anthropic = Fake::new(vec![sse("data: {\"delta\":{\"text\":\"half\"}}\n\ndata: {\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n")]);
        let half = Completion { text: "half".into(), cut: true };
        tauri::async_runtime::block_on(async {
            let client = reqwest::Client::new();
            let open = |url: String| { let client = client.clone(); async move { client.get(url).send().await.unwrap() } };
            let mut shown = false;
            assert_eq!(read_google_stream(open(google.url.clone()).await, None, &mut shown).await.unwrap(), half);
            for (fake, is_anthropic) in [(&openai, false), (&anthropic, true)] {
                let response = open(fake.url.clone()).await;
                assert_eq!(read_chat_stream(response, is_anthropic, &|_| {}, &|_| {}, &mut shown).await.unwrap(), half);
            }
        });

        let blocked = Fake::new(vec![json(200, r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#)]);
        let error = google_ask(&[endpoint(&blocked)], "AQ.blocked").unwrap_err();
        assert!(error.starts_with("Google blocked this answer (SAFETY)"), "{error}");
    }

    #[test]
    fn a_refused_output_allowance_is_lowered_once() {
        use crate::knowledge::fake_provider::{json, Fake};
        let fake = Fake::new(vec![
            json(400, r#"{"error":{"message":"maxOutputTokens value of 16384 but the supported range is from 1 (inclusive) to 8193 (exclusive)."}}"#),
            json(200, GOOGLE_OK),
        ]);
        let payload = serde_json::json!({"contents":[],"generationConfig":{"maxOutputTokens":16384}});
        let clock = WaitClock::default();
        let report = |_: Option<&str>| {};
        let limiter = Limiter::quick();
        let mut call = Call::new(&limiter, "allowance".into(), "Google", true, &clock, &report);
        let answer = tauri::async_runtime::block_on(google_native_exchange(
            &reqwest::Client::new(), &[endpoint(&fake)], "AQ.allowance", &payload, None, &mut call,
        ));
        assert_eq!(answer.unwrap().text, "hello");
        assert_eq!(fake.calls(), 2);
    }

    #[test]
    fn default_selection_uses_global_provider_while_saved_and_invalid_ids_stay_distinct() {
        let mut default = crate::config::OmniRouteConfig::default();
        default.provider = "google".into();
        default.base_url = "https://generativelanguage.googleapis.com/v1beta/openai/".into();
        default.model = "gemini-2.5-flash".into();
        default.api_key = "fixture-only-secret".into();
        let saved = crate::config::OmniRouteConfig { provider: "openai".into(), model: "saved-model".into(), ..Default::default() };
        let settings = ModelSettings {
            routes: [("CHAT".into(), "saved-profile".into())].into_iter().collect(),
            providers: vec![ConfiguredModel { id: "saved-profile".into(), name: "Saved".into(), config: saved.clone(), capabilities: vec!["generation".into()] }],
            ..Default::default()
        };

        // The UI's empty string is explicit Default model, independent of any
        // task-level route; it resolves to global Gemini configuration.
        let selected = resolve_model_config(Some(""), "CHAT", &settings, &default).unwrap();
        assert_eq!(selected.provider, "google");
        assert_eq!(selected.base_url, "https://generativelanguage.googleapis.com/v1beta/openai/");
        assert_eq!(selected.model, "gemini-2.5-flash");

        assert_eq!(resolve_model_config(Some("saved-profile"), "CHAT", &settings, &default).unwrap().model, "saved-model");
        assert_eq!(resolve_model_config(None, "CHAT", &settings, &default).unwrap().model, "saved-model");
        assert_eq!(resolve_model_config(Some("removed-profile"), "CHAT", &settings, &default).unwrap_err(), "Selected provider unavailable");
    }

    #[test]
    fn request_timeout_defaults_and_deserializes_missing_fields() {
        let settings = ModelSettings::default();
        assert_eq!(
            settings.request_timeout_mode,
            RequestTimeoutMode::UntilFailure
        );
        assert_eq!(settings.request_timeout_seconds, 180);
        assert_eq!(settings.request_timeout(), None);

        let parsed: ModelSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            parsed.request_timeout_mode,
            RequestTimeoutMode::UntilFailure
        );
        assert_eq!(parsed.request_timeout_seconds, 180);
        let json = serde_json::to_value(ModelSettings::default()).unwrap();
        assert_eq!(json["requestTimeoutMode"], "until_failure");
        assert_eq!(json["requestTimeoutSeconds"], 180);

        let parsed: ModelSettings = serde_json::from_str(
            r#"{"requestTimeoutMode":"custom","requestTimeoutSeconds":90}"#,
        )
        .unwrap();
        assert_eq!(parsed.request_timeout_mode, RequestTimeoutMode::Custom);
        assert_eq!(parsed.request_timeout(), Some(Duration::from_secs(90)));
    }

    #[test]
    fn custom_request_timeout_is_clamped() {
        let mut settings = ModelSettings {
            request_timeout_mode: RequestTimeoutMode::Custom,
            request_timeout_seconds: 300,
            ..Default::default()
        };
        assert_eq!(settings.request_timeout(), Some(Duration::from_secs(300)));
        settings.request_timeout_seconds = 0;
        assert_eq!(settings.request_timeout(), Some(Duration::from_secs(10)));
        settings.request_timeout_seconds = 24 * 60 * 60;
        assert_eq!(settings.request_timeout(), Some(Duration::from_secs(3600)));
    }

    #[test]
    fn privacy_defaults_and_localhost_forwarders() {
        assert_eq!(
            ModelSettings::default().privacy,
            PrivacyMode::AskBeforeCloud
        );
        assert_eq!(
            policy(&PrivacyMode::StrictLocal, false, true),
            PolicyDecision::Deny
        );
        assert_eq!(
            policy(&PrivacyMode::StrictLocal, true, false),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy(&PrivacyMode::AskBeforeCloud, false, true),
            PolicyDecision::Ask
        );
        assert_eq!(
            policy(&PrivacyMode::Hybrid, false, false),
            PolicyDecision::Ask
        );
        assert_eq!(
            policy(&PrivacyMode::Hybrid, false, true),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy(&PrivacyMode::CloudAllowed, false, false),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn provider_errors_surface_actionable_details() {
        let auth = status_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#,
        );
        assert!(auth.starts_with("AUTHENTICATION:"));
        assert!(auth.contains("API key not valid"));

        let missing = status_error(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"error":{"message":"models/gemini-3.8-flash is not found"}}"#,
        );
        assert!(missing.starts_with("MODEL_OR_ENDPOINT_MISSING:"));
        assert!(missing.contains("models/gemini-3.8-flash"));

        let limited = status_error(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":{"message":"Resource exhausted"}}"#,
        );
        assert!(limited.starts_with("RATE_LIMITED:"));

        let generic = status_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"Bad   request"}}"#,
        );
        assert!(generic.starts_with("PROVIDER_ERROR:"));
        assert!(generic.contains("Bad request"));
    }

    #[test]
    fn normalizes_provider_tool_schemas_and_payloads() {
        let tools = serde_json::json!([
            {"type": "function", "function": {"name": "web_search", "description": "Search", "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "additionalProperties": false}}}
        ]);
        let normalized = normalize_tools(&tools);
        assert_eq!(normalized.len(), 1);
        assert_eq!(normalized[0].name, "web_search");
        let openai = openai_tools_payload(&normalized);
        assert_eq!(openai[0]["function"]["name"], "web_search");
        let anthropic = anthropic_tools_payload(&normalized);
        assert_eq!(anthropic[0]["input_schema"]["type"], "object");
        let google = gemini_function_declarations(&normalized);
        assert_eq!(google[0]["name"], "web_search");
        assert!(google[0]["parameters"].get("additionalProperties").is_none());

        let native = serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
            "tools": [{"functionDeclarations": [{"name": "search", "description": "d", "parameters": {"type": "object"}}]}]
        });
        assert_eq!(native["tools"][0]["functionDeclarations"][0]["name"], "search");
    }

    #[test]
    fn parses_native_tool_calls_from_all_provider_shapes() {
        let openai = serde_json::json!({
            "choices": [{"message": {"content": null, "tool_calls": [
                {"type": "function", "function": {"name": "search_vault", "arguments": "{\"query\":\"osmosis\"}"}}
            ]}}]
        });
        let calls = parse_openai_tool_calls(&openai);
        assert_eq!(calls[0].tool, "search_vault");
        assert_eq!(calls[0].input["query"], "osmosis");

        let anthropic = serde_json::json!({
            "content": [
                {"type": "text", "text": "Let me check."},
                {"type": "tool_use", "name": "read_note", "input": {"noteId": "abc"}}
            ]
        });
        let calls = parse_anthropic_tool_calls(&anthropic);
        assert_eq!(calls[0].tool, "read_note");
        assert_eq!(calls[0].input["noteId"], "abc");
        assert_eq!(extract_response_text(&anthropic).as_deref(), Some("Let me check."));

        let gemini = serde_json::json!({
            "candidates": [{"content": {"parts": [
                {"text": "Searching"},
                {"functionCall": {"name": "web_search", "args": {"query": "rust"}}}
            ]}}]
        });
        let calls = parse_gemini_tool_calls(&gemini);
        assert_eq!(calls[0].tool, "web_search");
        assert_eq!(calls[0].input["query"], "rust");
        let (text, _) = parse_gemini_body(&gemini);
        assert_eq!(text, "Searching");
    }

    #[test]
    fn renders_tool_calls_as_agent_compatible_json_fences() {
        let calls = vec![ToolCall {
            tool: "web_search".into(),
            input: serde_json::json!({"query": "osmosis"}),
        }];
        let rendered = render_tool_calls("", &calls);
        assert!(rendered.starts_with("```json\n"));
        assert!(rendered.contains("\"tool\":\"web_search\""));
        assert!(rendered.contains("\"input\":{\"query\":\"osmosis\"}"));
        let with_text = render_tool_calls("Let me look that up.", &calls);
        assert!(with_text.starts_with("Let me look that up."));
        assert!(with_text.contains("```json"));
        assert_eq!(render_tool_calls("plain", &[]), "plain");
    }

    #[test]
    fn stream_deltas_accumulate_fragmented_tool_arguments() {
        let mut openai_accums = Vec::new();
        accumulate_openai_stream_tool_calls(
            &mut openai_accums,
            &serde_json::json!({"tool_calls": [{"index": 0, "function": {"name": "search_vault", "arguments": "{\"query\":"}}]}),
        );
        accumulate_openai_stream_tool_calls(
            &mut openai_accums,
            &serde_json::json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"tokio\"}"}}]}),
        );
        let calls = finalize_stream_tool_calls(&openai_accums);
        assert_eq!(calls[0].tool, "search_vault");
        assert_eq!(calls[0].input["query"], "tokio");

        let mut anthropic_accums = Vec::new();
        accumulate_anthropic_stream_tool_calls(
            &mut anthropic_accums,
            &serde_json::json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "name": "read_note"}}),
        );
        accumulate_anthropic_stream_tool_calls(
            &mut anthropic_accums,
            &serde_json::json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"noteId\":\"n1\"}"}}),
        );
        let calls = finalize_stream_tool_calls(&anthropic_accums);
        assert_eq!(calls[0].tool, "read_note");
        assert_eq!(calls[0].input["noteId"], "n1");
    }

    #[test]
    fn google_native_prompt_uses_contents_and_function_declarations() {
        let messages = vec![
            Message { role: "system".into(), content: "Be concise.".into() },
            Message { role: "user".into(), content: "Find osmosis".into() },
        ];
        let tools = vec![NormalizedTool {
            name: "web_search".into(),
            description: "Search the web".into(),
            parameters: serde_json::json!({"type": "object", "properties": {"query": {"type": "string"}}, "additionalProperties": false}),
        }];
        let payload = google_native_payload(&messages, &tools, 0.2, 4096);
        assert_eq!(payload["systemInstruction"]["parts"][0]["text"], "Be concise.");
        assert_eq!(payload["contents"][0]["role"], "user");
        assert_eq!(payload["contents"][0]["parts"][0]["text"], "Find osmosis");
        assert_eq!(payload["tools"][0]["functionDeclarations"][0]["name"], "web_search");
        assert!(payload["tools"][0]["functionDeclarations"][0]["parameters"].get("additionalProperties").is_none());
    }

    #[test]
    fn google_reasoning_is_left_out_of_the_answer() {
        let body = serde_json::json!({"candidates":[{"content":{"parts":[
            {"text":"Let me think","thought":true},{"text":"{\"a\":1}"}]}}]});
        assert_eq!(parse_gemini_body(&body).0, "{\"a\":1}");
    }

    #[test]
    fn google_aq_keys_add_vertex_express_fallback() {
        let aq = google_native_endpoints(
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            "gemma-4-31b-it",
            false,
            true,
        );
        assert_eq!(aq.len(), 2);
        assert!(aq[0].starts_with("https://generativelanguage.googleapis.com/v1beta/models/gemma-4-31b-it:generateContent"));
        assert!(aq[1].starts_with("https://aiplatform.googleapis.com/v1/publishers/google/models/gemma-4-31b-it:generateContent"));
        let classic = google_native_endpoints(
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            "gemma-4-31b-it",
            false,
            false,
        );
        assert_eq!(classic.len(), 1);
        let native = google_native_base("https://generativelanguage.googleapis.com/v1beta/openai/");
        assert_eq!(native, "https://generativelanguage.googleapis.com/v1beta");
        assert_eq!(google_model_name("models/Gemma-4-31B-IT"), "gemma-4-31b-it");
    }

    #[test]
    fn local_endpoint_classification_distinguishes_managed_loopback_from_custom_servers() {
        let ollama = reqwest::Url::parse("http://127.0.0.1:11434/v1/chat/completions").unwrap();
        assert!(is_local_model_url(&ollama, "ollama"));
        assert!(!is_local_model_url(&ollama, "openai"));
        let remote = reqwest::Url::parse("https://api.openai.com/v1/chat/completions").unwrap();
        assert!(!is_local_model_url(&remote, "openai"));
    }

    #[test]
    fn r2_w1_m1_openrouter_requests_always_carry_attribution_headers() {
        assert!(is_openrouter_request(
            "openrouter",
            "https://api.openai.com/v1/chat/completions"
        ));
        assert!(is_openrouter_request(
            "custom-provider",
            "https://openrouter.ai/api/v1/chat/completions"
        ));
        assert!(is_openrouter_request(
            "openrouter",
            "https://OPENROUTER.AI:443/api/v1/chat/completions"
        ));
        assert!(!is_openrouter_request(
            "openai",
            "https://api.openai.com/v1/chat/completions"
        ));
        assert!(!is_openrouter_request("openai", "not-a-url"));

        let client = reqwest::Client::new();
        let request = apply_openrouter_headers(
            client.post("https://openrouter.ai/api/v1/chat/completions"),
            "openrouter",
            "https://openrouter.ai/api/v1/chat/completions",
        )
        .build()
        .unwrap();
        assert_eq!(
            request
                .headers()
                .get("HTTP-Referer")
                .and_then(|value| value.to_str().ok()),
            Some("https://prismnotes.app")
        );
        assert_eq!(
            request
                .headers()
                .get("X-Title")
                .and_then(|value| value.to_str().ok()),
            Some("Prism")
        );

        let request = apply_openrouter_headers(
            client.post("https://api.openai.com/v1/chat/completions"),
            "openai",
            "https://api.openai.com/v1/chat/completions",
        )
        .build()
        .unwrap();
        assert!(request.headers().get("HTTP-Referer").is_none());
        assert!(request.headers().get("X-Title").is_none());
    }

    #[test]
    fn r2_w1_m1_classify_openrouter_429_separates_daily_cap_from_upstream_congestion() {
        assert_eq!(
            classify_openrouter_429(
                r#"{"error":{"message":"Rate limit exceeded: free-models-per-day. Add 10 credits to unlock 1000 free model requests per day"}}"#
            ),
            OpenRouter429Kind::DailyQuotaLimit
        );
        assert_eq!(
            classify_openrouter_429("You have hit your DAILY LIMIT for free models."),
            OpenRouter429Kind::DailyQuotaLimit
        );
        assert_eq!(
            classify_openrouter_429("Not enough credits for this request."),
            OpenRouter429Kind::DailyQuotaLimit
        );
        assert_eq!(
            classify_openrouter_429("Please add 10 credits to your account."),
            OpenRouter429Kind::DailyQuotaLimit
        );
        assert_eq!(
            classify_openrouter_429(
                r#"{"error":{"message":"google/gemma-4-31b-it:free is temporarily rate-limited upstream"}}"#
            ),
            OpenRouter429Kind::UpstreamCongested
        );
        assert_eq!(
            classify_openrouter_429("upstream provider overloaded"),
            OpenRouter429Kind::UpstreamCongested
        );
        assert_eq!(classify_openrouter_429(""), OpenRouter429Kind::UpstreamCongested);
    }

    #[test]
    fn r2_w1_m1_parse_retry_after_secs_clamps_between_one_and_four() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert_eq!(parse_retry_after_secs(&headers), None);
        headers.insert(reqwest::header::RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&headers), Some(2));
        headers.insert(reqwest::header::RETRY_AFTER, " 3 ".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&headers), Some(3));
        headers.insert(reqwest::header::RETRY_AFTER, "0".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&headers), Some(1));
        headers.insert(reqwest::header::RETRY_AFTER, "120".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&headers), Some(4));
        headers.insert(reqwest::header::RETRY_AFTER, "soon".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&headers), None);
    }

    #[test]
    fn r2_w1_m1_openrouter_free_models_use_native_fallback_field() {
        let mut payload = serde_json::json!({"model": "google/gemma-4-31b-it:free"});
        apply_openrouter_free_fallback(&mut payload, true, "google/gemma-4-31b-it:free");
        assert_eq!(
            payload["models"],
            serde_json::json!(["google/gemma-4-31b-it:free", "openrouter/free"])
        );

        let mut auto = serde_json::json!({"model": "openrouter/free"});
        apply_openrouter_free_fallback(&mut auto, true, "openrouter/free");
        assert!(auto.get("models").is_none());
        assert!(is_openrouter_free_model("openrouter/free"));
        assert!(is_openrouter_free_model("z-ai/glm-5.3:free"));
        assert!(!is_openrouter_free_model("openai/gpt-5.4"));

        let mut paid = serde_json::json!({"model": "openai/gpt-5.4"});
        apply_openrouter_free_fallback(&mut paid, true, "openai/gpt-5.4");
        assert!(paid.get("models").is_none());

        let mut non_openrouter = serde_json::json!({"model": "some/model:free"});
        apply_openrouter_free_fallback(&mut non_openrouter, false, "some/model:free");
        assert!(non_openrouter.get("models").is_none());
    }

    #[test]
    fn r2_w1_m2_prism_local_endpoint_is_classified_as_local() {
        let endpoint = reqwest::Url::parse("http://127.0.0.1:43210/v1/chat/completions").unwrap();
        assert!(is_local_model_url(&endpoint, crate::local_llm::PROVIDER_ID));
        assert!(is_local_model_url(&endpoint, "ollama"));
        assert!(!is_local_model_url(&endpoint, "openrouter"));
    }

    #[test]
    fn kilo_429_policy_routes_transient_free_limits_to_auto_free_once() {
        assert_eq!(KILO_AUTO_FREE_MODEL, "kilo-auto/free");
        assert!(is_kilo_request(
            "kilo",
            "https://ai-gateway.kilo.ai/api/v1/chat/completions"
        ));
        assert!(is_kilo_request(
            "kilocode",
            "https://example.invalid/chat/completions"
        ));
        assert!(is_kilo_request(
            "custom-provider",
            "https://ai-gateway.kilo.ai/api/v1/chat/completions"
        ));
        assert!(!is_kilo_request(
            "openai",
            "https://api.openai.com/v1/chat/completions"
        ));
        assert!(is_kilo_free_model("google/gemma-4-31b-it:free"));
        assert!(is_kilo_free_model("kilo-auto/free"));
        assert!(!is_kilo_free_model("openai/gpt-5.4"));

        assert_eq!(
            classify_kilo_429(
                "google/gemma-4-31b-it:free",
                false,
                r#"{"error":{"message":"upstream provider overloaded"}}"#
            ),
            Kilo429Action::RetryAutoFree
        );
        assert_eq!(
            classify_kilo_429(
                "kilo-auto/free",
                false,
                r#"{"error":{"message":"upstream provider rate limited"}}"#
            ),
            Kilo429Action::RetryAutoFree
        );
        assert_eq!(
            classify_kilo_429(
                "kilo-auto/free",
                true,
                r#"{"error":{"message":"upstream provider overloaded"}}"#
            ),
            Kilo429Action::Congested
        );
        assert_eq!(
            classify_kilo_429(
                "z-ai/glm-5.3:free",
                false,
                "You have hit your daily limit for free models."
            ),
            Kilo429Action::QuotaLimit
        );
        assert_eq!(
            classify_kilo_429("openai/gpt-5.4", false, "upstream overloaded"),
            Kilo429Action::NoFallback
        );
    }

    #[test]
    fn kilo_requests_clear_openrouter_attribution_headers_on_fallback() {
        let client = reqwest::Client::new();
        for (provider, url) in [
            (
                "kilo",
                "https://ai-gateway.kilo.ai/api/v1/chat/completions",
            ),
            (
                "kilo",
                "https://openrouter.ai/api/v1/chat/completions",
            ),
            (
                "custom-provider",
                "https://ai-gateway.kilo.ai/api/v1/chat/completions",
            ),
        ] {
            let request = apply_provider_attribution_headers(client.post(url), provider, url)
                .build()
                .unwrap();
            assert!(
                request.headers().get("HTTP-Referer").is_none(),
                "kilo request leaked HTTP-Referer for {provider} {url}"
            );
            assert!(
                request.headers().get("X-Title").is_none(),
                "kilo request leaked X-Title for {provider} {url}"
            );
        }
        let openrouter = "https://openrouter.ai/api/v1/chat/completions";
        let request =
            apply_provider_attribution_headers(client.post(openrouter), "openrouter", openrouter)
                .build()
                .unwrap();
        assert_eq!(
            request
                .headers()
                .get("HTTP-Referer")
                .and_then(|value| value.to_str().ok()),
            Some("https://prismnotes.app")
        );
        assert_eq!(
            request
                .headers()
                .get("X-Title")
                .and_then(|value| value.to_str().ok()),
            Some("Prism")
        );
    }

    #[test]
    fn openai_oauth_plan_limits_return_actionable_guidance() {
        assert!(is_openai_oauth_request("openai", "oauth"));
        assert!(is_openai_oauth_request(" OpenAI ", " OAuth "));
        assert!(!is_openai_oauth_request("openai", "api_key"));
        assert!(!is_openai_oauth_request("openrouter", "oauth"));
        assert!(is_openai_plan_limit_status(402));
        assert!(is_openai_plan_limit_status(403));
        assert!(is_openai_plan_limit_status(429));
        assert!(!is_openai_plan_limit_status(401));
        assert!(!is_openai_plan_limit_status(400));

        let limited = openai_plan_limit_error(
            403,
            r#"{"error":{"message":"Your ChatGPT plan does not include this model."}}"#,
        );
        assert!(limited.starts_with("RATE_LIMITED:"));
        assert!(limited.contains("ChatGPT Plus, Pro, Go, or Business"));
        assert!(limited.contains("kilo-auto/free"));
        assert!(limited.contains("openrouter/free"));
        assert!(limited.contains("Qwen 3.5"));
        assert!(limited.contains("Your ChatGPT plan does not include this model"));

        let quota = openai_plan_limit_error(429, "");
        assert!(quota.starts_with("RATE_LIMITED:"));
        assert!(quota.contains("ChatGPT Plus, Pro, Go, or Business"));
        assert!(quota.contains("(429)"));
    }
}

/// The built-in formatter is deterministic and cannot send content externally.
pub fn format(content: &str) -> String {
    crate::engine::formatter::format_note_content(content)
}


#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    state: String,
    command: Option<String>,
    message: String,
}

/// Content-free, explicit readiness checks. Never installs or starts a process.
#[tauri::command]
pub async fn model_service_status(app: tauri::AppHandle, task: String) -> Result<ServiceStatus, String> {
    super::current(&app)?;
    let cfg = crate::config::load_runtime_config(&app).ok_or("Configure an AI provider first")?;
    let model = match cfg.models.routes.get(&task) {
        Some(id) => &cfg.models.providers.iter().find(|p| &p.id == id).ok_or("Selected provider unavailable")?.config,
        None => &cfg.omni_route,
    };
    if model.provider.trim().eq_ignore_ascii_case(crate::local_llm::PROVIDER_ID)
        || crate::local_llm::is_sentinel_base_url(&model.base_url)
    {
        let installed = match crate::local_llm::tier_for_model_or_id(&model.model) {
            Some(tier) => crate::local_llm::tier_is_installed(&app, tier),
            None => !crate::local_llm::installed_tier_models(&app).is_empty(),
        };
        return Ok(ServiceStatus {
            state: if installed { "ready" } else { "unavailable" }.into(),
            command: None,
            message: if installed {
                "Prism manages the local Qwen 3.5 server and starts it on demand. Retry your request.".into()
            } else {
                "No local Qwen 3.5 model is downloaded yet. Download one in Settings → AI assistant.".into()
            },
        });
    }
    let url = reqwest::Url::parse(&model.base_url).map_err(|_| "Invalid provider URL")?;
    let local = url.host_str().is_some_and(|host| host == "localhost" || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()));
    let command = match model.provider.as_str() {
        "ollama" if local => Some("ollama serve".into()),
        "omniroute" if local => Some("omniroute".into()),
        _ => None,
    };
    if !local || command.is_none() {
        return Ok(ServiceStatus { state: "manual".into(), command: None, message: "Check the configured provider address, credentials, and service. Prism does not start remote or custom services.".into() });
    }
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(3)).build().map_err(|e| e.to_string())?;
    let key = crate::config::provider_key_async(model).await?;
    let mut request = client.get(format!("{}/models", model.base_url.trim_end_matches('/')));
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let (state, message) = match request.send().await {
        Ok(r) if r.status().is_success() => ("ready", "Service is reachable. Retry your request when ready; model availability is checked when dispatched."),
        Ok(r) if matches!(r.status().as_u16(), 401 | 403) => ("authentication", "Service is running, but credentials were rejected. Check provider settings."),
        Ok(_) => ("configuration", "Service responded, but its models endpoint is unavailable. Check the configured base URL."),
        Err(_) => ("unavailable", "Start the installed service in your terminal, then check again. No software or models will be installed by Prism."),
    };
    Ok(ServiceStatus { state: state.into(), command, message: message.into() })
}
