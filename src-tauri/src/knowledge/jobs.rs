//! Durable bounded scheduler. Foreground and background have separate slots.
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
use std::time::Duration;
thread_local! {static ACTIVE: std::cell::RefCell<Option<JobContext>> = const {std::cell::RefCell::new(None)};}
struct ActiveGuard(Option<JobContext>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|a| *a.borrow_mut() = self.0.take());
    }
}

// ---------------------------------------------------------------------------
// In-memory fast path for job checkpoints.
//
// `JobContext::check` runs on hot loops (indexing, embedding, extraction waits,
// polling). Checking SQLite on every tick opened the database dozens of times
// per second; these registries answer cancellation and vault-generation checks
// in memory with zero database access. The SQLite state remains authoritative
// for persistence and is updated alongside every in-memory transition.
// ---------------------------------------------------------------------------
static CANCELLED_JOBS: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();
static VAULT_GENERATIONS: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
static JOB_RELEASE: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();

fn cancelled_jobs() -> &'static RwLock<HashSet<String>> {
    CANCELLED_JOBS.get_or_init(|| RwLock::new(HashSet::new()))
}
fn vault_generations() -> &'static RwLock<HashMap<String, String>> {
    VAULT_GENERATIONS.get_or_init(|| RwLock::new(HashMap::new()))
}
fn release_signal() -> &'static (Mutex<u64>, Condvar) {
    JOB_RELEASE.get_or_init(|| (Mutex::new(0), Condvar::new()))
}
fn release_generation() -> u64 {
    *release_signal()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
/// Wakes threads waiting for a job slot; they re-check their opportunity to
/// claim immediately instead of sleeping on a 40 ms timer.
pub(crate) fn notify_job_released() {
    let (lock, condvar) = release_signal();
    let mut generation = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *generation = generation.wrapping_add(1);
    condvar.notify_all();
}
fn wait_for_job_release(observed: u64) {
    let (lock, condvar) = release_signal();
    let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = condvar.wait_timeout_while(guard, Duration::from_millis(150), |generation| {
        *generation == observed
    });
}
/// Marks a job cancelled in memory immediately (also wakes waiting schedulers).
pub(crate) fn mark_job_cancelled(id: &str) {
    cancelled_jobs()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.to_string());
    notify_job_released();
}
fn is_job_cancelled(id: &str) -> bool {
    cancelled_jobs()
        .read()
        .map(|cancelled| cancelled.contains(id))
        .unwrap_or(false)
}
/// Seeds/updates one vault's active generation (called on job creation and by
/// the database fallback path).
pub(crate) fn record_vault_generation(scope: &super::Scope) {
    if let Ok(mut generations) = vault_generations().write() {
        generations.insert(scope.vault_id.clone(), scope.generation.clone());
    }
}
/// Called when the active vault changes: every previously recorded generation
/// is stale, so only the newly activated vault remains current.
pub(crate) fn vault_generation_changed(scope: &super::Scope) {
    if let Ok(mut generations) = vault_generations().write() {
        generations.clear();
        generations.insert(scope.vault_id.clone(), scope.generation.clone());
    }
}
fn recorded_vault_generation(vault_id: &str) -> Option<String> {
    vault_generations()
        .read()
        .ok()
        .and_then(|generations| generations.get(vault_id).cloned())
}
/// In-memory job checkpoint used first by `JobContext::check`.
///
/// Returns `None` only when the vault generation has not been seeded yet; the
/// caller then performs a one-time database fallback. In steady state this
/// never opens SQLite.
pub(crate) fn check_job_memory(id: &str, scope: &super::Scope) -> Option<Result<(), String>> {
    if is_job_cancelled(id) {
        return Some(Err("Operation cancelled".into()));
    }
    let generation = recorded_vault_generation(&scope.vault_id)?;
    if generation != scope.generation {
        mark_job_cancelled(id);
        return Some(Err("Vault changed".into()));
    }
    Some(Ok(()))
}

/// Runs at checkpoints inside work done under a job.
pub fn checkpoint() -> Result<(), String> {
    ACTIVE.with(|a| {
        if let Some(job) = a.borrow().as_ref() {
            job.check()?;
        }
        Ok(())
    })
}
/// The kind of the job this thread works for.
pub(crate) fn active_kind() -> Option<String> {
    let job = ACTIVE.with(|a| a.borrow().clone())?;
    let c = crate::db::init_db(&job.app).ok()?;
    c.query_row("SELECT kind FROM knowledge_jobs WHERE id=?1", [&job.id], |r| r.get(0))
        .ok()
}
/// A job's slot, given back for the length of a long wait.
pub(crate) struct LeftSlot {
    job: JobContext,
    priority: i64,
    retaken: bool,
}
/// Lets other work have this job's slot. `None` when it holds none.
pub(crate) fn leave_slot() -> Result<Option<LeftSlot>, String> {
    let Some(job) = ACTIVE.with(|a| a.borrow().clone()) else {
        return Ok(None);
    };
    let c = crate::db::init_db(&job.app)?;
    let Some(priority) = set_waiting(&c, &job.id)? else {
        return Ok(None);
    };
    notify_job_released();
    super::emit(&job.app, &c, &job.scope.vault_id, "job_changed", &job.id)?;
    Ok(Some(LeftSlot { job, priority, retaken: false }))
}
impl LeftSlot {
    pub async fn retake(mut self) -> Result<(), String> {
        loop {
            self.job.check()?;
            let c = crate::db::init_db(&self.job.app)?;
            if claim_waiting(&c, &self.job.id, self.priority)? {
                self.retaken = true;
                return super::emit(&self.job.app, &c, &self.job.scope.vault_id, "job_changed", &self.job.id);
            }
            drop(c);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
}
impl Drop for LeftSlot {
    /// The wait was abandoned: the row says again that its work goes on.
    fn drop(&mut self) {
        if !self.retaken {
            if let Ok(c) = crate::db::init_db(&self.job.app) {
                let _ = c.execute(
                    "UPDATE knowledge_jobs SET state='running',priority=?2 WHERE id=?1 AND state='queued'",
                    params![self.job.id, self.priority],
                );
            }
        }
    }
}
/// A waiting job is queued below every other, parked ones included. Returns
/// the priority it had. Study generation holds no slot.
fn set_waiting(c: &Connection, id: &str) -> Result<Option<i64>, String> {
    let priority: Option<i64> = c
        .query_row(
            "SELECT priority FROM knowledge_jobs WHERE id=?1 AND state='running' AND kind<>'STUDY_GENERATE'",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if priority.is_some() {
        c.execute(
            "UPDATE knowledge_jobs SET state='queued',priority=-2 WHERE id=?1 AND state='running'",
            [id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(priority)
}
fn claim_waiting(c: &Connection, id: &str, priority: i64) -> Result<bool, String> {
    c.execute(
        "UPDATE knowledge_jobs SET priority=?2 WHERE id=?1 AND state='queued' AND priority=-2",
        params![id, priority],
    )
    .map_err(|e| e.to_string())?;
    claim(c, id, priority)
}
pub fn approval_wait(waiting: bool) -> Result<(), String> {
    ACTIVE.with(|a| {
        if let Some(job) = a.borrow().as_ref() {
            let c = crate::db::init_db(&job.app)?;
            job.check()?;
            let updated = c
                .execute(
                    "UPDATE knowledge_jobs SET state=?2 WHERE id=?1 AND state NOT IN ('cancelled','failed','interrupted')",
                    params![
                        job.id,
                        if waiting {
                            "waiting_for_approval"
                        } else {
                            "queued"
                        }
                    ],
                )
                .map_err(|e| e.to_string())?;
            if updated == 0 {
                return Err("Operation cancelled".into());
            }
            notify_job_released();
            if !waiting {
                let priority = c
                    .query_row(
                        "SELECT priority FROM knowledge_jobs WHERE id=?1",
                        [&job.id],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                loop {
                    job.check()?;
                    let observed = release_generation();
                    if claim(&c, &job.id, priority)? {
                        break;
                    }
                    wait_for_job_release(observed);
                }
            }
            super::emit(&job.app, &c, &job.scope.vault_id, "job_changed", &job.id)?;
        }
        Ok(())
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub priority: i64,
    pub progress: f64,
    pub error: Option<String>,
}
fn state(c: &Connection, id: &str) -> Result<String, String> {
    c.query_row("SELECT state FROM knowledge_jobs WHERE id=?1", [id], |r| {
        r.get(0)
    })
    .map_err(|e| e.to_string())
}
pub fn recover(c: &Connection) -> Result<(), String> {
    recover_before(c, i64::MAX)
}
/// [`recover`] of the jobs last written before `started`.
fn recover_before(c: &Connection, started: i64) -> Result<(), String> {
    c.execute("UPDATE knowledge_jobs SET state='interrupted',error=CASE WHEN kind IN ('INDEX','EMBED','EMBED_BACKFILL') THEN 'Will refresh on the next vault index or embedding pass.' ELSE 'Prism closed before completion. Retry this operation.' END,updated_at=unixepoch() WHERE state IN ('running','queued','waiting_for_approval') AND NOT (kind='DOCUMENT_IMPORT' AND state='waiting_for_approval') AND updated_at<?1",[started]).map_err(|e|e.to_string())?;
    Ok(())
}
/// Recovery of the jobs left by a run that ended before `started`, waiting
/// for as long as the database is busy.
fn recover_retrying(
    mut open: impl FnMut() -> Result<Connection, String>,
    started: i64,
) -> Result<(), String> {
    crate::db::retry_busy(&|| true, || recover_before(&open()?, started))
}

/// [`recover`] at the start of the app. A database held by another program
/// (a second Prism, a virus scanner) delays it instead of stopping the app.
pub fn recover_at_start(app: &tauri::AppHandle) {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(i64::MAX, |d| d.as_secs() as i64);
    let Err(error) = crate::db::init_db(app).and_then(|c| recover(&c)) else {
        return;
    };
    log::warn!("interrupted jobs are not yet marked: {error}");
    let app = app.clone();
    std::thread::spawn(move || {
        // Only what was there at the start: this run's jobs are under way.
        if let Err(error) = recover_retrying(|| crate::db::init_db(&app), started) {
            log::warn!("interrupted jobs could not be marked: {error}");
        }
    });
}
#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn a_busy_database_delays_recovery_and_newer_jobs_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prism.db");
        let db = crate::db::Database::open(&path).unwrap();
        db.conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (id, updated) in [("old", 100), ("new", 5_000_000_000_i64)] {
            db.conn
                .execute(
                    "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,updated_at)
                     VALUES(?1,'v','INDEX',?1,0,'running','{}',?2)",
                    params![id, updated],
                )
                .unwrap();
        }
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(other);
        });
        let open = || {
            let conn = crate::db::Database::open(&path).map_err(|e| e.to_string())?.conn;
            conn.busy_timeout(std::time::Duration::from_millis(20))
                .map_err(|e| e.to_string())?;
            Ok(conn)
        };
        recover_retrying(open, 1_000).unwrap();
        release.join().unwrap();
        let state = |id: &str| -> String {
            db.conn
                .query_row("SELECT state FROM knowledge_jobs WHERE id=?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(state("old"), "interrupted");
        assert_eq!(state("new"), "running");
    }
}
pub fn run<T>(
    app: &tauri::AppHandle,
    kind: &str,
    priority: i64,
    key: &str,
    payload: serde_json::Value,
    work: impl FnOnce(&JobContext) -> Result<T, String>,
) -> Result<T, String> {
    let scope = super::current(app)?;
    let c = crate::db::init_db(app)?;
    let interrupted: Option<String> = c.query_row("SELECT id FROM knowledge_jobs WHERE vault_id=?1 AND dedup=?2 AND state='interrupted' AND kind IN ('INDEX','EMBED','EMBED_BACKFILL') ORDER BY created_at DESC LIMIT 1",params![scope.vault_id,key],|r|r.get(0)).optional().map_err(|e|e.to_string())?;
    let id = interrupted
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    run_with_id(app, &id, kind, priority, key, payload, work)
}
/// Runs a job with an identity chosen by the caller. Research persists its
/// session (and its job id) before the detached worker starts, so the id must
/// be known up front. Queueing, cancellation and completion semantics are
/// identical to [`run`].
pub fn run_with_id<T>(
    app: &tauri::AppHandle,
    id: &str,
    kind: &str,
    priority: i64,
    key: &str,
    payload: serde_json::Value,
    work: impl FnOnce(&JobContext) -> Result<T, String>,
) -> Result<T, String> {
    let scope = super::current(app)?;
    // Seed the in-memory generation before any checkpoint can run.
    record_vault_generation(&scope);
    let c = crate::db::init_db(app)?;
    let existing: Option<String> = c
        .query_row(
            "SELECT state FROM knowledge_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let tx = rusqlite::Transaction::new_unchecked(&c, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let count:i64=tx.query_row("SELECT count(*) FROM knowledge_jobs WHERE state IN ('queued','running','waiting_for_approval')",[],|r|r.get(0)).map_err(|e|e.to_string())?;
    if count >= 1024 {
        return Err("Background queue is full; retry when current work finishes".into());
    }
    let inserted=if existing.as_deref() == Some("interrupted") {tx.execute("UPDATE knowledge_jobs SET state='queued',progress=0,error=NULL,payload=?2,updated_at=unixepoch() WHERE id=?1 AND state='interrupted'",params![id,payload.to_string()])}
    else {tx.execute("INSERT OR IGNORE INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload) VALUES (?1,?2,?3,?4,?5,'queued',?6)",params![id,scope.vault_id,kind,key,priority,payload.to_string()])}.map_err(|e|e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    if inserted == 0 {
        return Err("An identical operation is already queued".into());
    }
    super::emit(app, &c, &scope.vault_id, "job_changed", id)?;
    let context = JobContext {
        app: app.clone(),
        id: id.to_string(),
        scope: scope.clone(),
    };
    loop {
        context.check()?;
        // Slot classes are claimed atomically by `claim`; wait on a Condvar
        // (150 ms bounded) instead of polling SQLite every 40 ms.
        let observed = release_generation();
        if crate::db::retry_busy(&|| priority <= 0, || claim(&c, id, priority))? {
            break;
        }
        wait_for_job_release(observed);
    }
    struct NotifyReleaseOnDrop;
    impl Drop for NotifyReleaseOnDrop {
        fn drop(&mut self) {
            notify_job_released();
        }
    }
    // Wakes queued jobs on every exit path (including cancellation errors).
    let _release = NotifyReleaseOnDrop;
    super::emit(app, &c, &scope.vault_id, "job_changed", id)?;
    let _active = ActiveGuard(ACTIVE.with(|a| a.replace(Some(context.clone()))));
    let result = work(&context).and_then(|value| {
        context.check()?;
        Ok(value)
    });
    // A background job (priority 0) waits to record how it ended: a row left
    // 'running' would hold its slot until the next start.
    crate::db::retry_busy(&|| priority <= 0, || {
        let status = if state(&c, id)? == "cancelled" {
            "cancelled"
        } else if result.is_ok() {
            "succeeded"
        } else {
            "failed"
        };
        c.execute("UPDATE knowledge_jobs SET state=?2,progress=CASE WHEN ?2='succeeded' THEN 1 ELSE progress END,error=?3,updated_at=unixepoch() WHERE id=?1",params![id,status,result.as_ref().err()]).map_err(|e|e.to_string())
    })?;
    super::emit(app, &c, &scope.vault_id, "job_changed", id)?;
    result
}
#[derive(Clone)]
pub struct JobContext {
    pub app: tauri::AppHandle,
    pub id: String,
    pub scope: super::Scope,
}
impl JobContext {
    fn record_vault_change(&self) -> Result<(), String> {
        let c = crate::db::init_db(&self.app)?;
        c.execute(
            "UPDATE knowledge_jobs SET state='cancelled',error='Vault changed' WHERE id=?1",
            [&self.id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Database fallback used only when the vault generation has not been
    /// seeded in memory (e.g. a job from a previous vault generation).
    fn check_from_db(&self) -> Result<(), String> {
        let c = crate::db::init_db(&self.app)?;
        let current = super::current(&self.app)?;
        record_vault_generation(&current);
        if current.generation != self.scope.generation {
            mark_job_cancelled(&self.id);
            c.execute(
                "UPDATE knowledge_jobs SET state='cancelled',error='Vault changed' WHERE id=?1",
                [&self.id],
            )
            .map_err(|e| e.to_string())?;
            return Err("Vault changed".into());
        }
        if ["cancelled", "failed", "interrupted"].contains(&state(&c, &self.id)?.as_str()) {
            mark_job_cancelled(&self.id);
            return Err("Operation cancelled".into());
        }
        Ok(())
    }
    pub fn check(&self) -> Result<(), String> {
        match check_job_memory(&self.id, &self.scope) {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => {
                if error == "Vault changed" {
                    self.record_vault_change()?;
                }
                Err(error)
            }
            None => self.check_from_db(),
        }
    }
    pub fn yield_background(&self) -> Result<(), String> {
        self.check()?;
        let c = crate::db::init_db(&self.app)?;
        let priority: i64 = c
            .query_row(
                "SELECT priority FROM knowledge_jobs WHERE id=?1",
                [&self.id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if priority >= 50 {
            return Ok(());
        }
        c.execute(
            "UPDATE knowledge_jobs SET state='queued' WHERE id=?1 AND state='running'",
            [&self.id],
        )
        .map_err(|e| e.to_string())?;
        notify_job_released();
        loop {
            self.check()?;
            let observed = release_generation();
            if claim(&c, &self.id, priority)? {
                break;
            }
            wait_for_job_release(observed);
        }
        Ok(())
    }
    /// Gives the slot up for `pause`, and takes it again behind every job of
    /// it that waits: a paused background job stands in nobody's way.
    pub fn park(&self, pause: std::time::Duration) -> Result<(), String> {
        self.check()?;
        let c = crate::db::init_db(&self.app)?;
        let parked = set_parked(&c, &self.id)?;
        if parked {
            notify_job_released();
        }
        std::thread::sleep(pause);
        if !parked {
            return self.check();
        }
        loop {
            self.check()?;
            let observed = release_generation();
            if claim_parked(&c, &self.id)? {
                return Ok(());
            }
            wait_for_job_release(observed);
        }
    }
    pub fn progress(&self, value: f64) -> Result<(), String> {
        self.check()?;
        let c = crate::db::init_db(&self.app)?;
        c.execute(
            "UPDATE knowledge_jobs SET progress=?2,updated_at=unixepoch() WHERE id=?1",
            params![self.id, value.clamp(0.0, 1.0)],
        )
        .map_err(|e| e.to_string())?;
        super::emit(&self.app, &c, &self.scope.vault_id, "job_changed", &self.id)
    }
}
fn list_knowledge_jobs_sync(app: &tauri::AppHandle) -> Result<Vec<Job>, String> {
    let scope = super::current(app)?;
    let c = crate::db::init_db(app)?;
    let mut stmt=c.prepare("SELECT id,kind,state,priority,progress,error FROM knowledge_jobs WHERE vault_id=?1 ORDER BY created_at DESC,id LIMIT 500").map_err(|e|e.to_string())?;
    let out = stmt
        .query_map([scope.vault_id], |r| {
            Ok(Job {
                id: r.get(0)?,
                kind: r.get(1)?,
                state: r.get(2)?,
                priority: r.get(3)?,
                progress: r.get(4)?,
                error: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(out)
}
#[tauri::command]
pub async fn list_knowledge_jobs(app: tauri::AppHandle) -> Result<Vec<Job>, String> {
    tauri::async_runtime::spawn_blocking(move || list_knowledge_jobs_sync(&app))
        .await
        .map_err(|e| e.to_string())?
}
/// Cancels a queued/running job synchronously and updates the in-memory
/// cancellation registry immediately. Returns whether an active job was
/// transitioned to cancelled.
pub fn cancel_knowledge_job_sync(app: &tauri::AppHandle, id: &str) -> Result<bool, String> {
    let scope = super::current(app)?;
    let c = crate::db::init_db(app)?;
    let updated = c
        .execute(
            "UPDATE knowledge_jobs SET state='cancelled',updated_at=unixepoch() WHERE id=?1 AND vault_id=?2 AND state IN ('queued','running','waiting_for_approval')",
            params![id, scope.vault_id],
        )
        .map_err(|e| e.to_string())?;
    if updated > 0 {
        mark_job_cancelled(id);
    }
    super::emit(app, &c, &scope.vault_id, "job_changed", id)?;
    Ok(updated > 0)
}
#[tauri::command]
pub async fn cancel_knowledge_job(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || {
        cancel_knowledge_job_sync(&app, &id).map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Starts background deferred-index maintenance. Thin alias so callers that
/// only depend on the jobs module can start it as well.
pub(crate) fn start_index_maintenance<A: super::schema::IntoAppHandle>(app: A) {
    super::schema::start_index_maintenance(app);
}

#[cfg(test)]
pub(crate) fn prune_finished_jobs(
    c: &Connection,
    vault_id: &str,
    batch: usize,
    max_batches: usize,
) -> Result<usize, String> {
    let mut batches = 0usize;
    prune_finished_jobs_while(c, vault_id, batch, || {
        batches += 1;
        batches <= max_batches.max(1)
    })
}

/// Prunes terminal jobs, keeping the newest 1000 per vault for history and every
/// `interrupted` row needed for resume flows. Deletes batch by batch until
/// nothing is left or `keep_going` returns false. The cutoff is found once and the table is walked once, by rowid.
pub(crate) fn prune_finished_jobs_while(
    c: &Connection,
    vault_id: &str,
    batch: usize,
    mut keep_going: impl FnMut() -> bool,
) -> Result<usize, String> {
    if vault_id.is_empty() {
        return Ok(0);
    }
    let error = |e: rusqlite::Error| e.to_string();
    let cutoff: Option<(i64, String)> = c
        .query_row(
            "SELECT created_at,id FROM knowledge_jobs
             WHERE vault_id=?1 AND state IN ('succeeded','failed','cancelled')
             ORDER BY created_at DESC, id DESC LIMIT 1 OFFSET 999",
            [vault_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(error)?;
    let Some((cutoff_created, cutoff_id)) = cutoff else {
        return Ok(0);
    };
    let (mut removed, mut after) = (0usize, 0i64);
    while keep_going() {
        let rowids: Vec<i64> = {
            let mut stmt = c
                .prepare_cached(
                    "SELECT rowid FROM knowledge_jobs
                     WHERE rowid>?5 AND +vault_id=?1
                       AND +state IN ('succeeded','failed','cancelled')
                       AND (created_at < ?3 OR (created_at = ?3 AND id < ?4))
                     ORDER BY rowid LIMIT ?2",
                )
                .map_err(error)?;
            let rows = stmt
                .query_map(
                    params![vault_id, batch.max(1) as i64, cutoff_created, cutoff_id, after],
                    |r| r.get(0),
                )
                .map_err(error)?;
            rows.collect::<Result<_, _>>().map_err(error)?
        };
        let Some(last) = rowids.last() else {
            break;
        };
        after = *last;
        let json = serde_json::to_string(&rowids).map_err(|e| e.to_string())?;
        let tx = crate::db::begin_immediate(c)?;
        removed += tx
            .prepare_cached(
                "DELETE FROM knowledge_jobs WHERE rowid IN (SELECT value FROM json_each(?1))",
            )
            .map_err(error)?
            .execute([json])
            .map_err(error)?;
        tx.commit().map_err(error)?;
    }
    Ok(removed)
}

fn slot_for(kind: &str, priority: i64) -> &'static str {
    if kind == "STUDY_GENERATE" {
        "study"
    } else if matches!(kind, "EXTRACT" | "DOCUMENT_IMPORT") {
        // Ingestion owns its own slot so long YouTube/file imports never
        // starve vault indexing or embedding (and vice versa).
        "ingest"
    } else if kind == "STUDY_PODCAST_AUDIO" {
        // Voicing an episode takes many minutes; indexing, chat and model
        // requests must not wait for it.
        "audio"
    } else if kind == "RESEARCH_DISCOVER" {
        // The user waits for it, and it must not wait behind a backfill nor
        // hold chat's model requests back.
        "research"
    } else if priority >= 50 {
        "foreground"
    } else {
        "background"
    }
}

fn claim(c: &Connection, id: &str, priority: i64) -> Result<bool, String> {
    // Failed dependencies are terminal; missing/uncompleted dependencies cannot run.
    c.execute("UPDATE knowledge_jobs AS candidate SET state='failed',error='Dependency failed' WHERE state='queued' AND EXISTS(SELECT 1 FROM json_each(candidate.dependencies) d JOIN knowledge_jobs parent ON parent.id=d.value WHERE parent.state IN ('failed','cancelled','interrupted'))",[]).map_err(|e|e.to_string())?;
    let kind: Option<String> = c
        .query_row(
            "SELECT kind FROM knowledge_jobs WHERE id=?1 AND state='queued'",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(kind) = kind else {
        return Ok(false);
    };
    if kind == "STUDY_GENERATE" {
        // STUDY_GENERATE jobs coordinate their own concurrency through the
        // tiered study scheduler; they neither consume nor wait on the
        // foreground, background, or ingestion slots.
        let n = c
            .execute(
                "UPDATE knowledge_jobs AS target SET state='running',updated_at=unixepoch()
                 WHERE target.id=?1 AND target.state='queued'
                   AND NOT EXISTS(SELECT 1 FROM json_each(target.dependencies) dep LEFT JOIN knowledge_jobs parent ON parent.id=dep.value WHERE parent.state IS NULL OR parent.state!='succeeded')",
                [id],
            )
            .map_err(|e| e.to_string())?;
        return Ok(n == 1);
    }
    let slot = slot_for(&kind, priority);
    let slot_sql = "(CASE WHEN %s.kind IN ('EXTRACT','DOCUMENT_IMPORT') THEN 'ingest' WHEN %s.kind='STUDY_PODCAST_AUDIO' THEN 'audio' WHEN %s.kind='RESEARCH_DISCOVER' THEN 'research' WHEN %s.priority>=50 THEN 'foreground' ELSE 'background' END)";
    let running_sql = slot_sql.replace("%s", "running");
    let candidate_sql = slot_sql.replace("%s", "candidate");
    let sql = format!(
        "UPDATE knowledge_jobs SET state='running',updated_at=unixepoch()
         WHERE id=?1 AND state='queued'
           AND NOT EXISTS (
             SELECT 1 FROM knowledge_jobs running
             WHERE running.state='running'
               AND running.kind<>'STUDY_GENERATE'
               AND {running_sql}=?2
           )
           AND id=(
             SELECT candidate.id FROM knowledge_jobs candidate
             WHERE candidate.state='queued'
               AND candidate.kind<>'STUDY_GENERATE'
               AND {candidate_sql}=?2
               AND NOT EXISTS (
                 SELECT 1 FROM json_each(candidate.dependencies) dep
                 LEFT JOIN knowledge_jobs parent ON parent.id=dep.value
                 WHERE parent.state IS NULL OR parent.state!='succeeded'
               )
             ORDER BY candidate.priority DESC, candidate.created_at, candidate.id
             LIMIT 1
           )"
    );
    let n = c
        .execute(&sql, params![id, slot])
        .map_err(|e| e.to_string())?;
    Ok(n == 1)
}
/// A parked job is queued below every priority in use.
fn set_parked(c: &Connection, id: &str) -> Result<bool, String> {
    c.execute(
        // -1 already: a row reused after it was interrupted while parked.
        "UPDATE knowledge_jobs SET state='queued',priority=-1 WHERE id=?1 AND state='running' AND priority<=0",
        [id],
    )
    .map(|n| n == 1)
    .map_err(|e| e.to_string())
}
fn claim_parked(c: &Connection, id: &str) -> Result<bool, String> {
    c.execute(
        "UPDATE knowledge_jobs SET priority=0 WHERE id=?1 AND state='queued' AND priority=-1",
        [id],
    )
    .map_err(|e| e.to_string())?;
    claim(c, id, 0)
}
pub fn resume_embeddings(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Ok(scope) = super::current(&app) else {
            return;
        };
        let pending:Vec<(String,String,String)>=(||->Result<_,String>{let c=crate::db::init_db(&app)?;let mut st=c.prepare("SELECT id,kind,payload FROM knowledge_jobs WHERE vault_id=?1 AND state='interrupted' AND kind IN ('EMBED','EMBED_BACKFILL') LIMIT 256").map_err(|e|e.to_string())?;let rows=st.query_map([&scope.vault_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|e|e.to_string())?;rows.collect::<Result<_,_>>().map_err(|e|e.to_string())})().unwrap_or_default();
        for (id, kind, payload) in pending {
            if super::current(&app)
                .map(|s| s.generation != scope.generation)
                .unwrap_or(true)
            {
                break;
            }
            let result = if kind == "EMBED_BACKFILL" {
                crate::backfill_embeddings(app.clone()).await.map(|_| ())
            } else {
                let value: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
                let path = value["path"].as_str().unwrap_or("").to_string();
                match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        crate::schedule_embedding(
                            app.clone(),
                            path,
                            content,
                            value["blocks"].as_bool().unwrap_or(false),
                        )
                        .await
                    }
                    Err(e) => Err(e.to_string()),
                }
            };
            if let Ok(c) = crate::db::init_db(&app) {
                let _=c.execute("UPDATE knowledge_jobs SET state=?2,error=?3 WHERE id=?1 AND state='interrupted'",params![id,if result.is_ok(){"succeeded"}else{"failed"},result.err()]);
            }
            crate::knowledge::jobs::notify_job_released();
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_parked_backfill_leaves_its_slot_to_others() {
        let c = db();
        c.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        let job = |id: &str, state: &str| {
            c.execute(
                "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,created_at)
                 VALUES(?1,'v','EMBED_BACKFILL',?1,0,?2,'{}',?3)",
                params![id, state, id.len()],
            )
            .unwrap();
        };
        job("one", "running");
        job("other", "queued");
        assert!(!claim(&c, "other", 0).unwrap());
        assert!(set_parked(&c, "one").unwrap());
        // Though the parked one is older, the other gets the slot.
        assert!(claim(&c, "other", 0).unwrap());
        assert!(!claim_parked(&c, "one").unwrap());
        c.execute("UPDATE knowledge_jobs SET state='succeeded' WHERE id='other'", [])
            .unwrap();
        assert!(claim_parked(&c, "one").unwrap());
        assert_eq!(state(&c, "one").unwrap(), "running");
    }
    #[test]
    fn a_job_waiting_for_a_provider_leaves_its_slot_to_others() {
        let c = db();
        add(&c, "chat", 80, "[]");
        add(&c, "index", 60, "[]");
        assert!(claim(&c, "chat", 80).unwrap());
        assert!(!claim(&c, "index", 60).unwrap());
        assert_eq!(set_waiting(&c, "chat").unwrap(), Some(80));
        assert!(claim(&c, "index", 60).unwrap());
        // The slot is taken: the chat waits for it like any other job.
        assert!(!claim_waiting(&c, "chat", 80).unwrap());
        c.execute("UPDATE knowledge_jobs SET state='succeeded' WHERE id='index'", [])
            .unwrap();
        assert!(claim_waiting(&c, "chat", 80).unwrap());
        assert_eq!(state(&c, "chat").unwrap(), "running");
    }
    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        super::super::schema::migrate(&c).unwrap();
        c
    }
    fn add(c: &Connection, id: &str, priority: i64, deps: &str) {
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES (?1,'v','INDEX',?1,?2,'queued','{}',?3)",params![id,priority,deps]).unwrap();
    }
    #[test]
    fn priorities_reserve_foreground_and_respect_dependencies() {
        let c = db();
        add(&c, "background", 0, "[]");
        add(&c, "later", 10, "[]");
        add(&c, "foreground", 80, "[]");
        add(&c, "dependent", 90, "[\"foreground\"]");
        assert!(!claim(&c, "background", 0).unwrap());
        assert!(claim(&c, "later", 10).unwrap());
        assert!(claim(&c, "foreground", 80).unwrap());
        assert!(!claim(&c, "dependent", 90).unwrap());
        c.execute(
            "UPDATE knowledge_jobs SET state='succeeded' WHERE id='foreground'",
            [],
        )
        .unwrap();
        assert!(claim(&c, "dependent", 90).unwrap());
    }
    #[test]
    fn study_generate_jobs_run_concurrently_and_do_not_hold_the_foreground_slot() {
        let c = db();
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES ('s1','v','STUDY_GENERATE','s1',60,'queued','{}','[]'),('s2','v','STUDY_GENERATE','s2',60,'queued','{}','[]')", []).unwrap();
        // Both study generations can be claimed while the other is running.
        let first = claim(&c, "s1", 60).unwrap() || claim(&c, "s2", 60).unwrap();
        let second = if first { claim(&c, "s2", 60).unwrap() || claim(&c, "s1", 60).unwrap() } else { false };
        assert!(first && second, "two STUDY_GENERATE jobs must run concurrently");
        assert_eq!(state(&c, "s1").unwrap(), "running");
        assert_eq!(state(&c, "s2").unwrap(), "running");
        // Running study jobs do not block foreground extraction work.
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES ('extract','v','EXTRACT','extract',80,'queued','{}','[]')", []).unwrap();
        assert!(claim(&c, "extract", 80).unwrap());
    }
    #[test]
    fn ingestion_slot_is_independent_of_index_and_embed_slots() {
        let c = db();
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES ('extract','v','EXTRACT','extract',10,'queued','{}','[]'),('index','v','INDEX','index',80,'queued','{}','[]'),('embed','v','EMBED','embed',10,'queued','{}','[]')", []).unwrap();
        // EXTRACT (ingestion slot) can run while INDEX (foreground) and EMBED
        // (background) also run independently.
        assert!(claim(&c, "extract", 10).unwrap());
        assert!(claim(&c, "index", 80).unwrap());
        assert!(claim(&c, "embed", 10).unwrap());
        // A DOCUMENT_IMPORT shares the ingestion slot with EXTRACT, so it waits.
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES ('doc','v','DOCUMENT_IMPORT','doc',10,'queued','{}','[]')", []).unwrap();
        assert!(!claim(&c, "doc", 10).unwrap());
        // Ending the ingestion job frees only the ingestion slot.
        c.execute("UPDATE knowledge_jobs SET state='succeeded' WHERE id='extract'", [])
            .unwrap();
        assert!(claim(&c, "doc", 10).unwrap());
        assert_eq!(state(&c, "index").unwrap(), "running");
        assert_eq!(state(&c, "embed").unwrap(), "running");
    }
    #[test]
    fn research_does_not_wait_for_background_or_chat_work() {
        let c = db();
        add(&c, "backfill", 0, "[]");
        add(&c, "chat", 80, "[]");
        add(&c, "research", 15, "[]");
        c.execute("UPDATE knowledge_jobs SET kind='RESEARCH_DISCOVER' WHERE id='research'", [])
            .unwrap();
        assert!(claim(&c, "chat", 80).unwrap());
        assert!(claim(&c, "backfill", 0).unwrap());
        assert!(claim(&c, "research", 15).unwrap());
    }

    #[test]
    fn voicing_a_podcast_does_not_hold_up_other_work() {
        let c = db();
        c.execute("INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,dependencies) VALUES ('podcast','v','STUDY_PODCAST_AUDIO','podcast',50,'queued','{}','[]'),('second','v','STUDY_PODCAST_AUDIO','second',50,'queued','{}','[]'),('chat','v','STUDY_CHAT','chat',80,'queued','{}','[]'),('embed','v','EMBED','embed',10,'queued','{}','[]')", []).unwrap();
        assert!(claim(&c, "podcast", 50).unwrap());
        assert!(claim(&c, "chat", 80).unwrap());
        assert!(claim(&c, "embed", 10).unwrap());
        // Only one episode is voiced at a time.
        assert!(!claim(&c, "second", 50).unwrap());
        c.execute("UPDATE knowledge_jobs SET state='succeeded' WHERE id='podcast'", [])
            .unwrap();
        assert!(claim(&c, "second", 50).unwrap());
    }
    #[test]
    fn job_check_cancels_immediately_via_in_memory_registry() {
        let scope = super::super::Scope {
            vault_id: "jobs-memory-test-vault".into(),
            root: std::path::PathBuf::from("/tmp/jobs-memory-test"),
            generation: "generation-current".into(),
        };
        record_vault_generation(&scope);
        assert!(matches!(
            check_job_memory("jobs-memory-ok", &scope),
            Some(Ok(()))
        ));
        mark_job_cancelled("jobs-memory-cancelled");
        assert_eq!(
            check_job_memory("jobs-memory-cancelled", &scope)
                .unwrap()
                .unwrap_err(),
            "Operation cancelled"
        );
        let stale = super::super::Scope {
            generation: "generation-old".into(),
            ..scope
        };
        assert_eq!(
            check_job_memory("jobs-memory-stale", &stale)
                .unwrap()
                .unwrap_err(),
            "Vault changed"
        );
    }
    #[test]
    fn cancellation_failure_and_crash_recovery() {
        let c = db();
        add(&c, "cancelled", 10, "[]");
        c.execute(
            "UPDATE knowledge_jobs SET state='cancelled' WHERE id='cancelled'",
            [],
        )
        .unwrap();
        assert!(!claim(&c, "cancelled", 10).unwrap());
        add(&c, "child", 10, "[\"cancelled\"]");
        assert!(!claim(&c, "child", 10).unwrap());
        assert_eq!(state(&c, "child").unwrap(), "failed");
        add(&c, "active", 10, "[]");
        assert!(claim(&c, "active", 10).unwrap());
        recover(&c).unwrap();
        assert_eq!(state(&c, "active").unwrap(), "interrupted");
    }
}
