//! Native Research Runtime.
//!
//! The command surface returns immediately: a session and its job identity are
//! persisted, then a detached worker runs the pipeline (`discover`). Web access
//! is always a permission-gated tool action, never an implicit query.
mod answer;
pub(crate) mod dedupe;
pub(crate) mod discover;
pub(crate) mod fetch;
pub(crate) mod notes;
pub(crate) mod providers;
pub(crate) mod rank;
pub(crate) mod store;

use crate::knowledge::{self, jobs, models, operations, Scope};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

const SEARCH_KEY_SERVICE: &str = "com.prism.app.models";
const SEARCH_KEY_NAME: &str = "research-exa";
const CACHE_KEPT: Duration = Duration::from_secs(30 * 24 * 3600);
const INTERRUPTED: &str = "Prism closed before this research finished. Run it again.";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Relevance {
    pub lexical: f64,
    pub domain: f64,
    pub freshness: f64,
    pub graph_proximity: f64,
    pub final_score: f64,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub key: String,
    pub title: String,
    pub url: String,
    pub domain: String,
    pub snippet: String,
    pub extracted_chars: usize,
    pub relevance: Relevance,
    pub duplicate_of: Option<String>,
    pub why: String,
    /// Citation number; set once.
    #[serde(default)]
    pub n: Option<u32>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub passages: Vec<String>,
    #[serde(default)]
    pub cited: bool,
    /// Sessions from before passages read every page in full.
    #[serde(default = "yes")]
    pub full_text: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stats {
    pub found: usize,
    pub sites: usize,
    pub read: usize,
    pub cited: usize,
    pub seconds: u64,
    /// Sources in the session's list; `found` counts every page seen.
    pub kept: usize,
}

fn no_answer() -> String {
    "none".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchSession {
    pub session_id: String,
    pub job_id: String,
    pub query: String,
    pub depth: String,
    pub include_web: bool,
    pub use_sources: bool,
    pub collection_id: Option<String>,
    pub status: String,
    pub phase: String,
    pub progress: f64,
    pub candidates: Vec<Candidate>,
    pub added_keys: Vec<String>,
    pub error: Option<String>,
    pub created: i64,
    #[serde(default)]
    pub answer: String,
    #[serde(default = "no_answer")]
    pub answer_state: String,
    #[serde(default)]
    pub answer_error: Option<String>,
    #[serde(default)]
    pub queries: Vec<String>,
    #[serde(default)]
    pub stats: Stats,
    #[serde(default)]
    pub follow_ups: Vec<String>,
    #[serde(default)]
    pub notices: Vec<String>,
    #[serde(default)]
    pub follow_up_of: Option<String>,
    #[serde(default)]
    pub unchecked: Vec<[usize; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchStart {
    pub job_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchPreview {
    pub title: String,
    pub text: String,
    pub url: Option<String>,
    pub chars: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchListed {
    pub session_id: String,
    pub query: String,
    pub depth: String,
    pub status: String,
    pub created: i64,
    pub stats: Stats,
    pub follow_up_of: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchStatus {
    pub exa_key: bool,
    pub searxng_url: String,
}

// ---------------------------------------------------------------------------
// Session files
// ---------------------------------------------------------------------------

/// Runs of this process that are still going. A stored "running" session that
/// is not among them was cut off.
fn active() -> std::sync::MutexGuard<'static, HashSet<String>> {
    static ACTIVE: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    ACTIVE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sessions_dir(root: &Path) -> Result<PathBuf, String> {
    let dir = store::sessions_dir(root);
    operations::validate(root, &dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn session_path(root: &Path, session_id: &str) -> Result<PathBuf, String> {
    session_id
        .parse::<uuid::Uuid>()
        .map_err(|_| "Invalid research session ID")?;
    let path = sessions_dir(root)?.join(format!("{session_id}.json"));
    operations::validate(root, &path)?;
    Ok(path)
}

fn save_session(root: &Path, session: &ResearchSession) -> Result<(), String> {
    let path = session_path(root, &session.session_id)?;
    let bytes = serde_json::to_vec_pretty(session).map_err(|e| e.to_string())?;
    operations::atomic_write(&path, &bytes, false)
}

fn load_session(root: &Path, session_id: &str) -> Result<ResearchSession, String> {
    let path = session_path(root, session_id)?;
    let raw = std::fs::read_to_string(path)
        .map_err(|_| "Research session not found".to_string())?;
    let mut session: ResearchSession =
        serde_json::from_str(&raw).map_err(|_| "Research session is unreadable".to_string())?;
    session.candidates.iter_mut().for_each(tidy_candidate);
    Ok(session)
}

/// Sessions saved earlier hold provider text as it came.
fn tidy_candidate(candidate: &mut Candidate) {
    candidate.title = providers::strip_markup(&candidate.title).trim().into();
    candidate.snippet = providers::strip_markup(&candidate.snippet).trim().into();
    for passage in &mut candidate.passages {
        *passage = providers::strip_markup(passage).trim().into();
    }
    candidate.passages.retain(|passage| !passage.trim().is_empty() && !fetch::wall_passage(passage));
    if fetch::wall_passage(&candidate.snippet) {
        candidate.snippet.clear();
    }
}

/// Marks a session whose run ended without saying so.
fn settle(session: &mut ResearchSession) -> bool {
    if !matches!(session.status.as_str(), "queued" | "running") || active().contains(&session.session_id) {
        return false;
    }
    session.status = "failed".into();
    session.phase = "failed".into();
    session.error = Some(INTERRUPTED.into());
    if session.answer_state == "writing" {
        session.answer_state = "failed".into();
        session.answer_error = Some(INTERRUPTED.into());
    }
    true
}

/// Every readable session file, one at a time: together they can be large.
fn session_files<T: serde::de::DeserializeOwned>(root: &Path) -> impl Iterator<Item = T> {
    sessions_dir(root)
        .ok()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "json"))
        .filter_map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok())
}

/// The newest stored candidate of each wanted key.
fn stored_candidates(root: &Path, keys: &HashSet<String>) -> Vec<Candidate> {
    let mut found: HashMap<String, (i64, Candidate)> = HashMap::new();
    for session in session_files::<ResearchSession>(root) {
        for candidate in session.candidates {
            if keys.contains(&candidate.key)
                && found.get(&candidate.key).is_none_or(|(created, _)| *created < session.created)
            {
                found.insert(candidate.key.clone(), (session.created, candidate));
            }
        }
    }
    found
        .into_values()
        .map(|(_, mut candidate)| {
            tidy_candidate(&mut candidate);
            candidate
        })
        .collect()
}

fn stored_candidate(root: &Path, key: &str) -> Option<Candidate> {
    stored_candidates(root, &HashSet::from([key.to_string()])).pop()
}

/// The part of a session file the list needs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionHead {
    session_id: String,
    query: String,
    depth: String,
    status: String,
    created: i64,
    #[serde(default)]
    stats: Stats,
    #[serde(default)]
    follow_up_of: Option<String>,
}

fn list_sessions(root: &Path, limit: usize) -> Vec<ResearchListed> {
    let mut heads: Vec<SessionHead> = session_files(root).collect();
    heads.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.session_id.cmp(&b.session_id)));
    heads
        .into_iter()
        .take(limit)
        .map(|head| {
            let cut_off = matches!(head.status.as_str(), "queued" | "running")
                && !active().contains(&head.session_id);
            ResearchListed {
                status: if cut_off { "failed".into() } else { head.status },
                session_id: head.session_id,
                query: head.query,
                depth: head.depth,
                created: head.created,
                stats: head.stats,
                follow_up_of: head.follow_up_of,
            }
        })
        .collect()
}

fn prune_cache(root: &Path) {
    // The sessions are only read when something is old enough to go.
    if !store::has_old_cache(root, CACHE_KEPT) {
        return;
    }
    let used = session_files::<ResearchSession>(root)
        .flat_map(|session| session.candidates)
        .filter_map(|candidate| store::key_sha(&candidate.key).map(str::to_owned))
        .collect();
    store::prune_cache(root, &used, CACHE_KEPT);
}

// ---------------------------------------------------------------------------
// What a run starts from
// ---------------------------------------------------------------------------

fn notebook_entry(source: &crate::study::Source) -> rank::Entry {
    let title = [&source.title, &source.path, &source.id]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    let url = source
        .url
        .clone()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| source.path.clone());
    let domain = Some(dedupe::domain(&url))
        .filter(|domain| !domain.is_empty())
        .unwrap_or_else(|| "vault".into());
    let text: String = source.text.chars().take(60_000).collect();
    rank::Entry {
        key: source.id.clone(),
        title,
        url,
        domain,
        excerpts: rank::best_passages(std::slice::from_ref(&text), &[], 3),
        full: Some(text),
        notebook: true,
        ..rank::Entry::default()
    }
}

/// Whether notebook sources took part in this session or any it followed up,
/// and the subject of that chain of questions. A session of the chain that
/// cannot be read counts as if notebook sources had been used.
fn chain(root: &Path, previous: &ResearchSession) -> (bool, String) {
    let mut session = previous.clone();
    let mut private = false;
    let mut questions = Vec::new();
    for _ in 0..64 {
        private |= session.use_sources;
        questions.push(session.query.clone());
        let Some(id) = session.follow_up_of.as_deref() else {
            break;
        };
        let Ok(before) = load_session(root, id) else {
            private = true;
            break;
        };
        session = before;
    }
    private |= questions.len() >= 64;
    // The first question names the subject; the latest narrows it.
    let mut topic = questions.pop().unwrap_or_default();
    if let Some(latest) = questions.first().filter(|latest| **latest != topic) {
        topic = format!("{topic} {latest}");
    }
    (private, topic)
}

/// The sources a follow-up takes over: those the earlier answer cited.
fn earlier(root: &Path, previous: &ResearchSession, use_sources: bool) -> discover::Earlier {
    let cited = previous.candidates.iter().any(|candidate| candidate.cited);
    let sources = previous
        .candidates
        .iter()
        .filter(|candidate| candidate.n.is_some() && (candidate.cited || !cited))
        .filter(|candidate| use_sources || candidate.key.starts_with("web:"))
        .take(if cited { 12 } else { 6 })
        .map(|candidate| {
            let full = store::key_sha(&candidate.key)
                .filter(|_| candidate.full_text)
                .and_then(|sha| store::cache_source(root, sha).or_else(|| store::snapshot_source(root, sha)))
                .map(|(_, text)| text);
            rank::Entry {
                key: candidate.key.clone(),
                title: candidate.title.clone(),
                url: candidate.url.clone(),
                domain: candidate.domain.clone(),
                published: candidate.published_at.clone(),
                excerpts: candidate.passages.clone(),
                full,
                notebook: !candidate.key.starts_with("web:"),
                n: candidate.n,
                reused: true,
                ..rank::Entry::default()
            }
        })
        .collect();
    let (private, topic) = chain(root, previous);
    discover::Earlier {
        question: previous.query.clone(),
        topic,
        answer: previous.answer.clone(),
        private,
        sources,
        next_n: previous.candidates.iter().filter_map(|c| c.n).max().unwrap_or(0) + 1,
    }
}

fn build_inputs(
    app: &tauri::AppHandle,
    scope: &Scope,
    session: &ResearchSession,
) -> Result<discover::Inputs, String> {
    let today = notes::retrieved_date(crate::study::now());
    let mut inputs = discover::Inputs {
        root: scope.root.clone(),
        notebook: Vec::new(),
        context: Vec::new(),
        existing: Vec::new(),
        earlier: session
            .follow_up_of
            .as_deref()
            .and_then(|id| load_session(&scope.root, id).ok())
            .map(|previous| earlier(&scope.root, &previous, session.use_sources)),
        year: today.get(..4).and_then(|year| year.parse().ok()).unwrap_or(2026),
        today,
    };
    let Some(id) = session.collection_id.as_deref() else {
        return Ok(inputs);
    };
    let library = crate::study::db(scope)?;
    let notebook = crate::study::collection(&library, id)?;
    let keys = crate::study::source_ids(&library, id)?;
    let index = crate::db::init_db(app)?;
    if session.use_sources {
        inputs.context = rank::term_list(notebook["title"].as_str().unwrap_or_default());
    }
    for key in keys.iter().take(50) {
        let Ok(source) = crate::study::resolve(&index, scope, key) else {
            continue;
        };
        inputs.existing.push(dedupe::ExistingSource {
            key: source.id.clone(),
            title: source.title.clone(),
            url: source.url.clone(),
            path: (source.kind == "note" && !source.path.is_empty()).then(|| source.path.clone()),
        });
        if session.use_sources && !source.missing {
            if inputs.notebook.len() < 8 {
                inputs.context.extend(rank::term_list(&source.title));
            }
            inputs.notebook.push(notebook_entry(&source));
        }
    }
    let mut seen = HashSet::new();
    inputs.context.retain(|term| seen.insert(term.clone()));
    inputs.context.truncate(64);
    Ok(inputs)
}

// ---------------------------------------------------------------------------
// The run inside the app
// ---------------------------------------------------------------------------

struct AppEnv {
    app: tauri::AppHandle,
    job: jobs::JobContext,
    session_id: String,
    request_id: Option<String>,
    web: bool,
    privacy_checked: Mutex<Instant>,
}

impl discover::Env for AppEnv {
    fn check(&self) -> Result<(), String> {
        self.job.check()?;
        if !self.web {
            return Ok(());
        }
        let mut checked = self.privacy_checked.lock().unwrap_or_else(|p| p.into_inner());
        if checked.elapsed() >= Duration::from_secs(1) {
            let settings = crate::config::load_runtime_config(&self.app).unwrap_or_default();
            if settings.models.privacy == models::PrivacyMode::StrictLocal {
                return Err("Strict Local blocks this external content request".into());
            }
            *checked = Instant::now();
        }
        Ok(())
    }

    fn emit(&self, event: &str, mut payload: Value) {
        payload["jobId"] = json!(self.job.id);
        payload["sessionId"] = json!(self.session_id);
        let _ = self.app.emit(event, payload);
    }

    fn save(&self, session: &ResearchSession) {
        if let Err(error) = save_session(&self.job.scope.root, session) {
            log::warn!("research session not saved: {error}");
        }
    }

    fn fetcher(&self) -> discover::Fetcher {
        Arc::new(|url| {
            Box::pin(async move { fetch::read_url(&url).await.map(|page| (page.title, page.text)) })
        })
    }

    async fn meaning(&self, question: &str, texts: Vec<String>) -> Option<Vec<f32>> {
        // Only a model that is already loaded; never load one for this.
        let engine = self
            .app
            .try_state::<crate::AppState>()?
            .embeddings
            .try_lock()
            .ok()?
            .as_ref()?
            .as_ref()
            .ok()?
            .clone();
        let question = question.to_string();
        tauri::async_runtime::spawn_blocking(move || {
            let started = Instant::now();
            let embed = |text: String| engine.embed_texts(&[text]).ok()?.pop();
            let asked = embed(question)?;
            let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::EPSILON);
            let mut scores = Vec::new();
            for text in texts {
                // One at a time, so that a slow processor is not held long.
                if started.elapsed() > Duration::from_secs(2) {
                    return None;
                }
                let found = embed(text.chars().take(600).collect())?;
                let dot: f32 = asked.iter().zip(&found).map(|(a, b)| a * b).sum();
                scores.push(dot / (norm(&asked) * norm(&found)));
            }
            Some(scores)
        })
        .await
        .ok()?
    }

    async fn model(
        &self,
        messages: Vec<models::Message>,
        on_text: Option<&(dyn Fn(&str) + Send + Sync)>,
        on_wait: &dyn Fn(Option<&str>),
    ) -> Result<(String, bool), String> {
        let request = models::ModelRequest {
            provider_id: None,
            task: "RESEARCH".into(),
            messages,
            request_id: self.request_id.clone(),
            vault_path: Some(self.job.scope.root.to_string_lossy().to_string()),
            session_id: Some(self.session_id.clone()),
            tools: None,
            max_output_tokens: None,
        };
        match on_text {
            Some(on_text) => models::execute_stream_reporting(&self.app, request, on_text, on_wait)
                .await
                .map(|reply| (reply.text, reply.cut)),
            None => models::execute_reporting(&self.app, request, on_wait)
                .await
                .map(|text| (text, false)),
        }
    }
}

fn search_key() -> Option<String> {
    keyring::Entry::new(SEARCH_KEY_SERVICE, SEARCH_KEY_NAME)
        .ok()?
        .get_password()
        .ok()
        .filter(|key| !key.trim().is_empty())
}

/// The services of one run or chat search, with the user's own key and server.
pub(crate) fn services(app: &tauri::AppHandle, exa_results: usize) -> providers::Services {
    let settings = crate::config::load_runtime_config(app).unwrap_or_default();
    providers::Services::new(
        providers::Endpoints::public(&settings.research_searxng_url),
        search_key(),
        exa_results,
    )
}

/// How a run that ended leaves its session.
fn finish(session: &mut ResearchSession, outcome: Result<(), String>, cancelled: bool) {
    match outcome {
        Ok(()) => {
            session.status = "done".into();
            session.phase = "done".into();
            session.progress = 1.0;
            session.error = None;
        }
        Err(error) => {
            let cancelled = cancelled
                || error.contains("Operation cancelled")
                || error.contains("Vault changed");
            session.status = if cancelled { "cancelled" } else { "failed" }.into();
            session.phase = session.status.clone();
            session.error = (!cancelled).then(|| error.clone());
            if session.answer_state == "writing" {
                // The text so far stays.
                session.answer_state = match (cancelled, session.answer.is_empty()) {
                    (true, false) => "done",
                    (true, true) => "none",
                    (false, _) => "failed",
                }
                .into();
                session.answer_error = (!cancelled).then_some(error);
            }
        }
    }
}

const PANICKED: &str = "Research stopped because of an internal error.";

/// Turns a panic into a failed run, so the session and its job are closed
/// like after any other error.
fn caught<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| Err(PANICKED.into()))
}

/// Records how a run ended and takes it off the list of running ones.
fn close(root: &Path, session: &mut ResearchSession, outcome: Result<(), String>, cancelled: bool) {
    finish(session, outcome, cancelled);
    if let Err(error) = save_session(root, session) {
        session.status = "failed".into();
        session.error = Some(error);
    }
    active().remove(&session.session_id);
}

fn job_cancelled(app: &tauri::AppHandle, job_id: &str) -> bool {
    crate::db::init_db(app)
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT state FROM knowledge_jobs WHERE id=?1",
                [job_id],
                |row| row.get::<_, String>(0),
            )
            .ok()
        })
        .is_some_and(|state| state == "cancelled")
}

fn consent_destination(searxng: &str, use_sources: bool) -> String {
    let notebook = if use_sources { ", including your selected notebook sources" } else { "" };
    format!(
        "Web research: {}, and the pages they list. Your AI model reads what is found{notebook}",
        providers::destinations(searxng)
    )
}

fn work(
    app: &tauri::AppHandle,
    job: &jobs::JobContext,
    session: &mut ResearchSession,
    request_id: Option<String>,
) -> Result<(), String> {
    let scope = job.scope.clone();
    // One upfront approval covers all web searches, page fetches and model
    // calls for this run.
    if session.include_web {
        let settings = crate::config::load_runtime_config(app).unwrap_or_default();
        tauri::async_runtime::block_on(models::authorize_research_run(
            app,
            &scope,
            &consent_destination(&settings.research_searxng_url, session.use_sources),
            &session.query,
            &job.id,
        ))?;
    }
    prune_cache(&scope.root);
    let inputs = build_inputs(app, &scope, session)?;
    let env = AppEnv {
        app: app.clone(),
        job: job.clone(),
        session_id: session.session_id.clone(),
        request_id,
        web: session.include_web,
        privacy_checked: Mutex::new(Instant::now()),
    };
    tauri::async_runtime::block_on(discover::run(&env, session, inputs, services(app, 25)))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn research_start(
    app: tauri::AppHandle,
    vault_path: String,
    collection_id: Option<String>,
    query: String,
    depth: String,
    include_web: bool,
    use_sources: bool,
    request_id: Option<String>,
    follow_up_of: Option<String>,
) -> Result<ResearchStart, String> {
    let session = ResearchSession {
        query,
        depth,
        include_web,
        use_sources,
        collection_id,
        follow_up_of,
        ..ResearchSession::default()
    };
    crate::offload::write(move || research_start_blocking(app, vault_path, session, request_id)).await
}

fn research_start_blocking(
    app: tauri::AppHandle,
    vault_path: String,
    mut session: ResearchSession,
    request_id: Option<String>,
) -> Result<ResearchStart, String> {
    discover::validate_request(&session.query, &session.depth, session.include_web, session.use_sources)?;
    let scope = crate::study::scope(&app, &vault_path)?;
    if let Some(id) = session.collection_id.as_deref() {
        let library = crate::study::db(&scope)?;
        crate::study::collection(&library, id).map_err(|_| "Notebook not found".to_string())?;
    }
    if let Some(id) = session.follow_up_of.as_deref() {
        load_session(&scope.root, id)?;
    }

    let session_id = uuid::Uuid::new_v4().to_string();
    let job_id = uuid::Uuid::new_v4().to_string();
    session.session_id = session_id.clone();
    session.job_id = job_id.clone();
    session.query = providers::clean_line(&session.query, 2_000);
    session.status = "queued".into();
    session.phase = "queued".into();
    session.answer_state = no_answer();
    session.created = crate::study::now();
    active().insert(session_id.clone());
    save_session(&scope.root, &session)?;

    let worker_app = app.clone();
    let worker_job_id = job_id.clone();
    let root = scope.root.clone();
    let dedup = format!("research:{session_id}");
    let payload = json!({"sessionId": session_id.clone(), "query": session.query.clone()});
    std::thread::spawn(move || {
        let outcome = caught(|| jobs::run_with_id(
            &worker_app,
            &worker_job_id,
            "RESEARCH_DISCOVER",
            15,
            &dedup,
            payload,
            |job| {
                // Caught here too: the job must not stay "running" and hold its slot.
                let result = caught(|| work(&worker_app, job, &mut session, request_id));
                models::revoke_run_grants(&job.id);
                result
            },
        ));
        let cancelled = outcome.is_err() && job_cancelled(&worker_app, &session.job_id);
        close(&root, &mut session, outcome, cancelled);
        let ids = |mut payload: Value| {
            payload["jobId"] = json!(session.job_id);
            payload["sessionId"] = json!(session.session_id);
            payload
        };
        let _ = worker_app.emit("research-candidates", ids(json!({"candidates": session.candidates})));
        let _ = worker_app.emit("research-answer", ids(json!({"text": session.answer, "done": true})));
        let mut phase = json!({"phase": session.phase, "progress": session.progress});
        if let Some(error) = &session.error {
            phase["detail"] = json!(error);
        }
        let _ = worker_app.emit("research-phase", ids(phase));
    });

    Ok(ResearchStart {
        job_id,
        session_id,
    })
}

#[tauri::command]
pub async fn research_cancel(
    app: tauri::AppHandle,
    job_id: String,
) -> Result<(), String> {
    crate::offload::write(move || research_cancel_blocking(app, job_id)).await
}

fn research_cancel_blocking(
    app: tauri::AppHandle,
    job_id: String,
) -> Result<(), String> {
    // Also stops a run whose job row is not written yet.
    jobs::mark_job_cancelled(&job_id);
    jobs::cancel_knowledge_job_sync(&app, &job_id).map(|_| ())
}

#[tauri::command]
pub async fn research_get(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<ResearchSession, String> {
    crate::offload::read(move || research_get_blocking(app, session_id)).await
}

fn research_get_blocking(
    app: tauri::AppHandle,
    session_id: String,
) -> Result<ResearchSession, String> {
    let scope = knowledge::current(&app)?;
    let mut session = load_session(&scope.root, &session_id)?;
    settle(&mut session);
    Ok(session)
}

#[tauri::command]
pub async fn research_list(
    app: tauri::AppHandle,
    vault_path: String,
    limit: Option<usize>,
) -> Result<Vec<ResearchListed>, String> {
    crate::offload::read(move || {
        let scope = crate::study::scope(&app, &vault_path)?;
        Ok(list_sessions(&scope.root, limit.unwrap_or(50).min(500)))
    })
    .await
}

fn delete_session(root: &Path, session_id: &str) -> Result<(), String> {
    let path = session_path(root, session_id)?;
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

#[tauri::command]
pub async fn research_delete(
    app: tauri::AppHandle,
    vault_path: String,
    session_id: String,
) -> Result<(), String> {
    crate::offload::write(move || {
        let scope = crate::study::scope(&app, &vault_path)?;
        if active().contains(&session_id) {
            return Err("Stop this research before deleting it.".into());
        }
        delete_session(&scope.root, &session_id)
    })
    .await
}

#[tauri::command]
pub async fn research_set_search_key(provider: String, key: String) -> Result<(), String> {
    if provider != "exa" {
        return Err("Unknown search provider".into());
    }
    crate::offload::write(move || {
        let entry = keyring::Entry::new(SEARCH_KEY_SERVICE, SEARCH_KEY_NAME)
            .map_err(|_| "System credential store unavailable; unlock or enable the credential store")?;
        let key = key.trim();
        if key.is_empty() {
            return match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(_) => Err("Cannot remove the key from the system credential store".into()),
            };
        }
        if key.len() > 500 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err("That does not look like an API key".into());
        }
        entry
            .set_password(key)
            .map_err(|_| "Cannot save the key to the system credential store".into())
    })
    .await
}

#[tauri::command]
pub async fn research_search_status(app: tauri::AppHandle) -> Result<SearchStatus, String> {
    crate::offload::read(move || {
        let settings = crate::config::load_runtime_config(&app).unwrap_or_default();
        Ok(SearchStatus {
            exa_key: search_key().is_some(),
            searxng_url: settings.research_searxng_url,
        })
    })
    .await
}

// ---------------------------------------------------------------------------
// Keeping sources
// ---------------------------------------------------------------------------

/// What is stored for a source whose page could not be read.
fn passages_text(candidate: &Candidate, reason: &str) -> String {
    let refused = reason == fetch::BLOCKED || reason.contains("returned HTTP");
    let mut text = if refused {
        "This is an excerpt from search results, because the site did not let Prism read the page.\n".to_string()
    } else {
        format!("Only the passages found by the search are saved here. The full page could not be read ({reason}).\n")
    };
    for passage in &candidate.passages {
        text.push('\n');
        for line in passage.lines() {
            text.push_str("> ");
            text.push_str(&line.replace('<', "&lt;").replace("![", "["));
            text.push('\n');
        }
    }
    text
}

fn cache_candidate(
    root: &Path,
    candidate: &Candidate,
    page: Result<String, String>,
) -> Result<(), String> {
    let sha = store::key_sha(&candidate.key).ok_or("Not a web source")?;
    let (text, extractor) = match page {
        Ok(text) => (text, store::PAGE_EXTRACTOR),
        // Nothing to keep: the source counts as unread.
        Err(_) if candidate.passages.is_empty() => return Ok(()),
        Err(reason) => (passages_text(candidate, &reason), store::PASSAGES_EXTRACTOR),
    };
    let meta = store::SourceMeta {
        url: candidate.url.clone(),
        title: candidate.title.clone(),
        fetched_at: crate::study::now(),
        content_type: "text/html".into(),
        extractor: extractor.into(),
        hash: sha.to_string(),
    };
    store::write_cache(root, &meta, &text)
}

/// Sources known only by their passages are read now, before they are saved.
/// One question of consent covers all of them.
pub(crate) async fn materialise(
    app: &tauri::AppHandle,
    root: PathBuf,
    keys: &[String],
) -> Result<(), String> {
    let wanted: HashSet<String> = keys.iter().take(100).map(|key| crate::study::normalize_key(key)).collect();
    let search = root.clone();
    let missing: Vec<Candidate> = crate::offload::read(move || {
        let unread = wanted
            .into_iter()
            .filter(|key| {
                store::key_sha(key).is_some_and(|sha| {
                    // Passages saved while offline are tried again.
                    !store::snapshot_exists(&search, sha)
                        && store::cache_source(&search, sha)
                            .is_none_or(|(meta, _)| meta.extractor == store::PASSAGES_EXTRACTOR)
                })
            })
            .collect();
        Ok(stored_candidates(&search, &unread))
    })
    .await?;
    if missing.is_empty() {
        return Ok(());
    }
    let addresses = missing
        .iter()
        .map(|c| c.url.as_str())
        .filter(|url| reqwest::Url::parse(url).is_ok_and(|url| fetch::refuse_local(&url).is_ok()))
        .collect::<Vec<_>>()
        .join("\n");
    let allowed = if addresses.is_empty() {
        // Nothing that may be opened; `read_url` refuses each.
        Ok(())
    } else {
        models::authorize_async_scoped(
            app,
            "The web pages of the sources you are saving",
            "WEB_FETCH",
            &addresses,
            false,
            false,
            Some(&format!("save:{}", uuid::Uuid::new_v4())),
        )
        .await
        .map(|_| ())
    };
    for batch in missing.chunks(6) {
        let pages: Vec<_> = batch
            .iter()
            .map(|candidate| {
                let (url, allowed) = (candidate.url.clone(), allowed.clone());
                tauri::async_runtime::spawn(async move {
                    allowed?;
                    fetch::read_url(&url).await.map(|page| page.text)
                })
            })
            .collect();
        for (candidate, page) in batch.iter().zip(pages) {
            let page = page.await.map_err(|e| e.to_string()).and_then(|page| page);
            cache_candidate(&root, candidate, page)?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn research_add_sources(
    app: tauri::AppHandle,
    vault_path: String,
    collection_id: String,
    keys: Vec<String>,
) -> Result<Value, String> {
    if keys.len() > 100 {
        return Err("Add at most 100 sources at once".into());
    }
    let (checked, path) = (app.clone(), vault_path.clone());
    let scope = crate::offload::read(move || crate::study::scope(&checked, &path)).await?;
    materialise(&app, scope.root, &keys).await?;
    crate::offload::write(move || research_add_sources_blocking(app, vault_path, collection_id, keys)).await
}

fn research_add_sources_blocking(
    app: tauri::AppHandle,
    vault_path: String,
    collection_id: String,
    keys: Vec<String>,
) -> Result<Value, String> {
    let scope = crate::study::scope(&app, &vault_path)?;
    let _lock = operations::lock()?;
    crate::study::check(&app, &scope)?;
    let library = crate::study::db(&scope)?;
    crate::study::collection(&library, &collection_id)?;
    add_to_notebook(&scope.root, &library, &collection_id, keys)
}

/// Adds the sources that have text. The reply is the notebook, with how many
/// hold only a search excerpt and which could not be read.
fn add_to_notebook(
    root: &Path,
    library: &rusqlite::Connection,
    collection_id: &str,
    keys: Vec<String>,
) -> Result<Value, String> {
    let mut normalized = Vec::new();
    let mut unread = Vec::new();
    let mut excerpts = 0;
    for key in keys {
        let key = crate::study::normalize_key(&key);
        let Some(sha) = store::key_sha(&key) else {
            return Err(format!("{key} is not a web source key"));
        };
        let Some((meta, _)) = store::source(root, sha) else {
            unread.push(key);
            continue;
        };
        if !store::snapshot_exists(root, sha) {
            store::promote(root, sha)?;
        }
        excerpts += usize::from(meta.extractor == store::PASSAGES_EXTRACTOR);
        normalized.push(key);
    }
    let mut notebook = if normalized.is_empty() {
        crate::study::collection(library, collection_id)?
    } else {
        crate::study::append_source_ids(library, collection_id, &normalized)?
    };
    notebook["excerpts"] = json!(excerpts);
    notebook["unreadKeys"] = json!(unread);
    Ok(notebook)
}

/// The form two addresses of one page share.
fn page_address(url: &str) -> Result<String, String> {
    dedupe::normalize_url(url).ok_or_else(|| "Enter a valid http(s) URL".into())
}

/// Refuses a URL that is already a source of the notebook.
fn check_new_url(
    app: &tauri::AppHandle,
    vault_path: &str,
    collection_id: &str,
    url: &str,
) -> Result<crate::knowledge::Scope, String> {
    let scope = crate::study::scope(app, vault_path)?;
    let normalized_url = page_address(url)?;
    {
        let library = crate::study::db(&scope)?;
        crate::study::collection(&library, collection_id)?;
        for key in crate::study::source_ids(&library, collection_id)? {
            let Some(sha) = store::key_sha(&key) else {
                continue;
            };
            let meta = store::snapshot_source(&scope.root, sha)
                .or_else(|| store::cache_source(&scope.root, sha))
                .map(|(meta, _)| meta);
            if meta
                .as_ref()
                .and_then(|meta| dedupe::normalize_url(&meta.url))
                .as_deref()
                == Some(normalized_url.as_str())
            {
                return Err("This URL is already a source in the notebook".into());
            }
        }
    }

    Ok(scope)
}

#[tauri::command]
pub async fn research_add_url(
    app: tauri::AppHandle,
    vault_path: String,
    collection_id: String,
    url: String,
) -> Result<Value, String> {
    let (checked_app, checked_collection, checked_url) =
        (app.clone(), collection_id.clone(), url.clone());
    let scope = crate::offload::read(move || {
        check_new_url(&checked_app, &vault_path, &checked_collection, &checked_url)
    })
    .await?;
    let page = fetch::fetch_page(&app, &url, &url).await?;
    let meta = store::SourceMeta {
        url: page.url.clone(),
        title: page.title.clone(),
        fetched_at: page.fetched_at,
        content_type: page.content_type,
        extractor: store::EXTRACTOR.into(),
        hash: page.hash.clone(),
    };
    crate::offload::write(move || {
        let _lock = operations::lock()?;
        let library = crate::study::db(&scope)?;
        crate::study::collection(&library, &collection_id)?;
        store::write_cache(&scope.root, &meta, &page.text)?;
        store::promote(&scope.root, &page.hash)?;
        crate::study::append_source_ids(
            &library,
            &collection_id,
            &[store::web_key(&page.hash)],
        )
    })
    .await
}

#[tauri::command]
pub async fn research_preview(
    app: tauri::AppHandle,
    key: String,
) -> Result<ResearchPreview, String> {
    crate::offload::read(move || research_preview_blocking(app, key)).await
}

fn preview(root: &Path, key: &str) -> Result<ResearchPreview, String> {
    match store::preview(root, key, 20_000) {
        Ok(preview) => Ok(ResearchPreview {
            title: preview.title,
            text: preview.text,
            url: preview.url,
            chars: preview.chars,
        }),
        // Not read in full: the session holds its passages.
        Err(error) => {
            let candidate = stored_candidate(root, key).ok_or(error)?;
            let text = candidate.passages.join("\n\n...\n\n");
            Ok(ResearchPreview {
                title: candidate.title,
                chars: text.chars().count(),
                text,
                url: Some(candidate.url),
            })
        }
    }
}

fn research_preview_blocking(
    app: tauri::AppHandle,
    key: String,
) -> Result<ResearchPreview, String> {
    let scope = knowledge::current(&app)?;
    preview(&scope.root, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> ResearchSession {
        ResearchSession {
            session_id: uuid::Uuid::new_v4().to_string(),
            job_id: uuid::Uuid::new_v4().to_string(),
            query: "quantum computing".into(),
            depth: "discover".into(),
            include_web: true,
            status: "queued".into(),
            phase: "queued".into(),
            answer_state: no_answer(),
            created: 1,
            ..ResearchSession::default()
        }
    }

    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn a_follow_up_gets_every_sign_and_figure_of_the_stored_passages() {
        let (_dir, root) = root();
        let raw = "## Cold\n- -5 \u{b0}C overnight, +3% growth\n> 50 mg a day is the #1 pick at 2 ** 8 | 10 h";
        let mut previous = session();
        previous.candidates = vec![serde_json::from_value(json!({
            "key": "web:abc", "title": "Cold", "url": "https://a.example/", "domain": "a.example",
            "snippet": "", "extractedChars": 0, "relevance": Relevance::default(),
            "duplicateOf": null, "why": "", "n": 1, "fullText": false,
            "passages": [rank::plain_text(raw)],
        }))
        .unwrap()];
        save_session(&root, &previous).unwrap();
        let stored = load_session(&root, &previous.session_id).unwrap();
        let taken = earlier(&root, &stored, false);
        assert_eq!(
            taken.sources[0].excerpts,
            ["Cold -5 \u{b0}C overnight, +3% growth > 50 mg a day is the #1 pick at 2 ** 8 | 10 h"]
        );
    }

    #[test]
    fn a_run_that_panics_ends_as_failed_and_is_no_longer_running() {
        let (_dir, root) = root();
        let mut session = session();
        session.status = "running".into();
        session.answer_state = "writing".into();
        active().insert(session.session_id.clone());
        let outcome = caught(|| -> Result<(), String> { panic!("a broken page") });
        close(&root, &mut session, outcome, false);
        assert!(!active().contains(&session.session_id));
        let stored = load_session(&root, &session.session_id).unwrap();
        assert_eq!((stored.status.as_str(), stored.phase.as_str()), ("failed", "failed"));
        assert_eq!(stored.answer_state, "failed");
        assert_eq!(stored.error.as_deref(), Some(PANICKED));
    }

    #[test]
    fn session_files_round_trip_under_the_vault() {
        let (_dir, root) = root();
        let session = session();
        save_session(&root, &session).unwrap();
        let loaded = load_session(&root, &session.session_id).unwrap();
        assert_eq!(loaded.session_id, session.session_id);
        assert_eq!(loaded.job_id, session.job_id);
        assert_eq!(loaded.query, "quantum computing");
        assert!(root
            .join(".prism/research/sessions")
            .join(format!("{}.json", session.session_id))
            .is_file());
    }

    #[test]
    fn a_session_saved_before_answers_still_opens() {
        let (_dir, root) = root();
        let id = uuid::Uuid::new_v4().to_string();
        let old = json!({"sessionId":id,"jobId":"j","query":"q","depth":"discover","includeWeb":true,"useSources":false,
            "collectionId":null,"status":"done","phase":"done","progress":1.0,"addedKeys":[],"error":null,"created":5,
            "candidates":[{"key":"web:x","title":"T","url":"https://example.com","domain":"example.com","snippet":"s",
                "extractedChars":10,"relevance":{"lexical":1.0,"domain":0.1,"freshness":0.0,"graphProximity":0.0,"finalScore":0.5},
                "duplicateOf":null,"why":"w"}]});
        std::fs::write(session_path(&root, &id).unwrap(), old.to_string()).unwrap();
        let loaded = load_session(&root, &id).unwrap();
        assert_eq!(loaded.answer_state, "none");
        assert_eq!(loaded.answer, "");
        assert!(loaded.candidates[0].full_text && loaded.candidates[0].n.is_none());
        let sent = serde_json::to_value(&loaded).unwrap();
        for field in ["answerState", "answerError", "followUps", "followUpOf", "unchecked", "stats", "notices", "queries"] {
            assert!(sent.get(field).is_some(), "{field}");
        }
        assert!(sent["candidates"][0].get("publishedAt").is_some());
        assert!(sent["candidates"][0].get("fullText").is_some());
    }

    #[test]
    fn a_run_that_was_cut_off_does_not_stay_running() {
        let (_dir, root) = root();
        let mut cut = session();
        cut.status = "running".into();
        cut.answer_state = "writing".into();
        save_session(&root, &cut).unwrap();
        active().insert(cut.session_id.clone());
        assert_eq!(list_sessions(&root, 50)[0].status, "queued".replace("queued", "running"));
        active().remove(&cut.session_id);
        assert_eq!(list_sessions(&root, 50)[0].status, "failed");
        let mut loaded = load_session(&root, &cut.session_id).unwrap();
        assert!(settle(&mut loaded));
        assert_eq!(loaded.answer_state, "failed");
        delete_session(&root, &cut.session_id).unwrap();
        delete_session(&root, &cut.session_id).unwrap();
        assert!(list_sessions(&root, 50).is_empty());
    }

    #[test]
    fn a_cancel_while_writing_keeps_the_text_so_far() {
        let mut cancelled = session();
        cancelled.answer_state = "writing".into();
        cancelled.answer = "Half an ans".into();
        finish(&mut cancelled, Err("Operation cancelled".into()), false);
        assert_eq!((cancelled.status.as_str(), cancelled.answer_state.as_str()), ("cancelled", "done"));
        assert_eq!(cancelled.answer, "Half an ans");
        assert_eq!(cancelled.error, None);

        let mut failed = session();
        finish(&mut failed, Err("Disk full".into()), false);
        assert_eq!((failed.status.as_str(), failed.error.as_deref()), ("failed", Some("Disk full")));
    }

    #[test]
    fn a_source_with_only_passages_can_be_previewed_and_saved() {
        let (_dir, root) = root();
        let url = "https://example.com/a";
        let mut session = session();
        session.candidates = vec![Candidate {
            key: rank::url_key(url),
            title: "A page".into(),
            url: url.into(),
            domain: "example.com".into(),
            snippet: String::new(),
            extracted_chars: 12,
            relevance: Relevance::default(),
            duplicate_of: None,
            why: String::new(),
            n: Some(1),
            published_at: None,
            passages: vec!["Exact words <img src=x>".into()],
            cited: true,
            full_text: false,
        }];
        save_session(&root, &session).unwrap();
        let key = rank::url_key(url);
        assert_eq!(preview(&root, &key).unwrap().text, "Exact words");
        cache_candidate(&root, &session.candidates[0], Err("HTTP 403".into())).unwrap();
        let (meta, text) = store::cache_source(&root, store::key_sha(&key).unwrap()).unwrap();
        assert_eq!(meta.extractor, store::PASSAGES_EXTRACTOR);
        assert!(text.contains("could not be read (HTTP 403)"));
        assert!(text.contains("> Exact words &lt;img src=x>"));

        let taken = earlier(&root, &session, false);
        assert_eq!(taken.next_n, 2);
        assert_eq!(taken.sources[0].n, Some(1));
        assert!(taken.sources[0].reused);
    }

    #[test]
    fn notebook_use_anywhere_before_a_follow_up_makes_it_private() {
        let (_dir, root) = root();
        let mut first = session();
        first.use_sources = true;
        save_session(&root, &first).unwrap();
        let mut second = session();
        second.follow_up_of = Some(first.session_id.clone());
        second.answer = "From the notes.".into();
        save_session(&root, &second).unwrap();
        let taken = earlier(&root, &second, false);
        assert!(taken.private);
        assert_eq!(taken.topic, "quantum computing");
        assert_eq!(taken.answer, "From the notes.");

        first.use_sources = false;
        save_session(&root, &first).unwrap();
        assert!(!earlier(&root, &second, false).private);
        delete_session(&root, &first.session_id).unwrap();
        assert!(earlier(&root, &second, false).private, "an unreadable link is not trusted");
    }

    #[test]
    fn the_consent_question_names_every_service() {
        let text = consent_destination("http://localhost:8888", true);
        for name in ["Exa", "Parallel", "OpenAlex", "Wikipedia", "http://localhost:8888/", "DuckDuckGo", "Brave", "notebook sources"] {
            assert!(text.contains(name), "{name}: {text}");
        }
        assert!(!consent_destination("", false).contains("SearXNG"));
    }

    #[test]
    fn a_session_saved_earlier_opens_without_markup_or_walls() {
        let (_dir, root) = root();
        let mut old = session();
        old.candidates = vec![serde_json::from_value(json!({
            "key": "web:abc", "title": "Water &amp; soil", "url": "https://a.example/", "domain": "a.example",
            "snippet": "evapotranspiration <sup>19</sup> , which", "extractedChars": 0, "relevance": Relevance::default(),
            "duplicateOf": null, "why": "", "n": 1, "fullText": false,
            "passages": ["evapotranspiration <sup>19</sup> , which", "Please enable JavaScript to proceed."],
        }))
        .unwrap()];
        save_session(&root, &old).unwrap();
        let stored = load_session(&root, &old.session_id).unwrap();
        assert_eq!(stored.candidates[0].title, "Water & soil");
        assert_eq!(stored.candidates[0].snippet, "evapotranspiration, which");
        assert_eq!(stored.candidates[0].passages, ["evapotranspiration, which"]);
        assert_eq!(earlier(&root, &stored, false).sources[0].excerpts, ["evapotranspiration, which"]);
    }

    #[test]
    fn a_notebook_gets_the_sources_with_text_and_hears_about_the_rest() {
        let (_dir, root) = root();
        let scope = knowledge::Scope { root: root.clone(), vault_id: "vault".into(), generation: String::new() };
        let library = crate::study::db(&scope).unwrap();
        library
            .execute(
                "INSERT INTO collections(id,title) VALUES('book','Book')",
                [],
            )
            .unwrap();
        let mut read = Candidate {
            key: rank::url_key("https://example.com/a"),
            url: "https://example.com/a".into(),
            title: "A".into(),
            ..serde_json::from_value(json!({
                "key": "", "title": "", "url": "", "domain": "example.com", "snippet": "", "extractedChars": 0,
                "relevance": Relevance::default(), "duplicateOf": null, "why": "",
            }))
            .unwrap()
        };
        read.passages = vec!["Found words.".into()];
        cache_candidate(&root, &read, Err(fetch::BLOCKED.into())).unwrap();
        let unread = rank::url_key("https://example.com/b");
        let reply = add_to_notebook(&root, &library, "book", vec![read.key.clone(), unread.clone()]).unwrap();
        assert_eq!(reply["sourceIds"], json!([read.key]));
        assert_eq!(reply["excerpts"], 1);
        assert_eq!(reply["unreadKeys"], json!([unread]));
    }
}
