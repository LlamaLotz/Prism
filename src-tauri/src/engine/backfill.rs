//! Background embedding of a vault: the open note first, then recently edited
//! notes, then the rest. Progress is whatever the provenance table says, so a
//! restart resumes where it stopped and nothing is inferred twice.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use tauri::{Emitter, Manager};

use crate::scale_events::{EmbeddingProgress, EMBEDDING_PROGRESS_CHANNEL};
use crate::structure::gemma;

/// Notes examined per page; only the pending ones of a page are held.
const PAGE: i64 = 256;
/// A backlog this small is embedded at once, as before; larger ones wait while
/// the user is at the keyboard or the machine runs on battery.
const SMALL_BACKLOG: u64 = 200;
const IDLE_BEFORE_WORK: Duration = Duration::from_secs(15);
const EMIT_EVERY: Duration = Duration::from_millis(500);
const FAILED_TASK: &str = "embedding_failed";

/// Pending: no current-model provenance for the note or its blocks.
const PENDING: &str = "(NOT EXISTS (SELECT 1 FROM knowledge_embedding_provenance p
        WHERE p.path=n.path AND p.kind='note' AND p.model=?2 AND p.hash=n.hash)
    OR NOT EXISTS (SELECT 1 FROM knowledge_embedding_provenance p
        WHERE p.path=n.path AND p.kind IN ('block','block_i8') AND p.model=?2 AND p.hash=n.hash
          AND (p.kind='block' OR NOT EXISTS (SELECT 1 FROM knowledge_embedding_provenance q
              WHERE q.path=n.path AND q.kind='block'))))";

fn page_sql() -> String {
    format!(
        "SELECT n.id, n.path, n.updated_at, {PENDING} FROM knowledge_notes n
         WHERE n.vault_id=?1 AND n.deleted=0 AND (n.updated_at, n.id) < (?3, ?4)
         ORDER BY n.updated_at DESC, n.id DESC LIMIT ?5"
    )
}

fn open_note_sql() -> String {
    format!(
        "SELECT {PENDING} FROM knowledge_notes n
         WHERE n.path=?3 AND n.vault_id=?1 AND n.deleted=0"
    )
}

fn opened() -> &'static Mutex<Option<String>> {
    static OPENED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    OPENED.get_or_init(Default::default)
}

/// Remembers the note the user is looking at; a running backfill takes it next.
pub fn note_opened(note_id: &str) {
    if let Ok(mut slot) = opened().lock() {
        *slot = Some(note_id.to_string());
    }
}

/// Latest progress of the running backfill, per vault.
fn running() -> &'static Mutex<HashMap<String, EmbeddingProgress>> {
    static RUNNING: OnceLock<Mutex<HashMap<String, EmbeddingProgress>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// What the backfill needs from the application.
pub trait Host {
    /// Fails once the job is cancelled or the vault changes.
    fn check(&self) -> Result<(), String>;
    fn embed(&self, path: &str, content: &str) -> Result<(), String>;
    /// Why large backlogs should wait right now.
    fn blocked(&self) -> Option<String>;
    /// Releases the job slot and waits a moment.
    fn wait(&self) -> Result<(), String>;
    fn emit(&self, progress: &EmbeddingProgress);
}

fn error(e: rusqlite::Error) -> String {
    format!("STORAGE_ERROR: {e}")
}

fn counts(conn: &Connection, vault_id: &str, model: &str) -> Result<(u64, u64), String> {
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
            [vault_id],
            |r| r.get(0),
        )
        .map_err(error)?;
    let embedded: i64 = conn
        .query_row(
            &format!(
                "SELECT count(*) FROM knowledge_notes n
                 WHERE n.vault_id=?1 AND n.deleted=0 AND NOT {PENDING}"
            ),
            params![vault_id, model],
            |r| r.get(0),
        )
        .map_err(error)?;
    Ok((embedded.max(0) as u64, total.max(0) as u64))
}

struct Run<'a, H: Host> {
    conn: &'a Connection,
    vault_id: &'a str,
    host: &'a H,
    progress: EmbeddingProgress,
    done: usize,
    /// Notes already attempted out of order (the ones that were open).
    attempted: HashSet<String>,
    last_emit: Option<Instant>,
}

impl<H: Host> Run<'_, H> {
    fn publish(&mut self, force: bool) {
        if let Ok(mut map) = running().lock() {
            map.insert(self.vault_id.to_string(), self.progress.clone());
        }
        if force || self.last_emit.is_none_or(|at| at.elapsed() >= EMIT_EVERY) {
            self.last_emit = Some(Instant::now());
            self.host.emit(&self.progress);
        }
    }

    /// Blocks while a large backlog should not be worked on.
    fn hold(&mut self) -> Result<(), String> {
        loop {
            self.host.check()?;
            let backlog = self
                .progress
                .total_notes
                .saturating_sub(self.progress.embedded_notes + self.progress.failed_notes);
            let reason = self.host.blocked().filter(|_| backlog > SMALL_BACKLOG);
            let state = if reason.is_some() { "paused" } else { "running" };
            let changed = self.progress.state != state || self.progress.reason != reason;
            self.progress.state = state.into();
            self.progress.reason = reason;
            self.publish(changed);
            if self.progress.reason.is_none() {
                return Ok(());
            }
            self.host.wait()?;
        }
    }

    /// One unreadable or failing note is counted and skipped.
    fn embed(&mut self, path: &str) -> Result<(), String> {
        let outcome = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|content| self.host.embed(path, &content));
        // A cancelled job fails inside the embed call; report that, not a bad note.
        self.host.check()?;
        match outcome {
            Ok(()) => {
                self.progress.embedded_notes += 1;
                self.done += 1;
            }
            Err(e) => {
                log::warn!("could not embed a note: {e}");
                self.progress.failed_notes += 1;
            }
        }
        self.publish(false);
        Ok(())
    }

    fn take_open_note(&mut self, model: &str) -> Result<(), String> {
        let Some(path) = opened().lock().ok().and_then(|slot| slot.clone()) else {
            return Ok(());
        };
        if self.attempted.contains(&path) {
            return Ok(());
        }
        let pending: Option<bool> = self
            .conn
            .prepare_cached(&open_note_sql())
            .map_err(error)?
            .query_row(params![self.vault_id, model, path], |r| r.get(0))
            .optional()
            .map_err(error)?;
        if pending == Some(true) {
            self.attempted.insert(path.clone());
            self.embed(&path)?;
        }
        Ok(())
    }

    fn all(&mut self, model: &str) -> Result<(), String> {
        let mut after = (i64::MAX, String::new());
        loop {
            self.host.check()?;
            let mut pending = Vec::new();
            let mut seen = 0;
            {
                let mut stmt = self.conn.prepare_cached(&page_sql()).map_err(error)?;
                let mut rows = stmt
                    .query(params![self.vault_id, model, after.0, after.1, PAGE])
                    .map_err(error)?;
                while let Some(row) = rows.next().map_err(error)? {
                    seen += 1;
                    after = (row.get(2).map_err(error)?, row.get(0).map_err(error)?);
                    if row.get::<_, bool>(3).map_err(error)? {
                        pending.push(row.get::<_, String>(1).map_err(error)?);
                    }
                }
            }
            for path in pending {
                self.hold()?;
                self.take_open_note(model)?;
                if !self.attempted.contains(&path) {
                    self.embed(&path)?;
                }
            }
            if seen < PAGE {
                return Ok(());
            }
        }
    }
}

/// Embeds every pending note of a vault and returns how many succeeded.
pub fn run(conn: &Connection, vault_id: &str, host: &impl Host) -> Result<usize, String> {
    let model = gemma::MODEL_SIGNATURE;
    let (embedded, total) = counts(conn, vault_id, model)?;
    let mut run = Run {
        conn,
        vault_id,
        host,
        progress: EmbeddingProgress {
            state: "running".into(),
            embedded_notes: embedded,
            total_notes: total,
            failed_notes: 0,
            reason: None,
        },
        done: 0,
        attempted: HashSet::new(),
        last_emit: None,
    };
    let result = run.all(model);
    run.progress.state = "idle".into();
    run.progress.reason = None;
    let _ = conn.execute(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES (?1,?2,'done',?3,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           cursor=excluded.cursor,updated_at=excluded.updated_at",
        params![vault_id, FAILED_TASK, run.progress.failed_notes.to_string()],
    );
    host.emit(&run.progress);
    if let Ok(mut map) = running().lock() {
        map.remove(vault_id);
    }
    result.map(|()| run.done)
}

/// Progress for the active vault: the running backfill's, else the stored state.
pub fn progress(app: &tauri::AppHandle) -> Result<EmbeddingProgress, String> {
    let mut idle = EmbeddingProgress {
        state: "idle".into(),
        embedded_notes: 0,
        total_notes: 0,
        failed_notes: 0,
        reason: None,
    };
    let Ok(scope) = crate::knowledge::current(app) else {
        return Ok(idle);
    };
    if let Some(live) = running()
        .lock()
        .ok()
        .and_then(|map| map.get(&scope.vault_id).cloned())
    {
        return Ok(live);
    }
    let conn = crate::db::init_db(app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    (idle.embedded_notes, idle.total_notes) =
        counts(&conn, &scope.vault_id, gemma::MODEL_SIGNATURE)?;
    idle.failed_notes = conn
        .query_row(
            "SELECT cursor FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![scope.vault_id, FAILED_TASK],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(error)?
        .flatten()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let engine_error = app.try_state::<crate::AppState>().and_then(|state| {
        let slot = state.embeddings.lock().ok()?;
        slot.as_ref()?.as_ref().err().cloned()
    });
    let availability = gemma::availability(app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let unavailable = engine_error
        .or_else(|| (availability.state != "ready").then_some(availability.message));
    if let Some(reason) = unavailable {
        idle.state = "unavailable".into();
        idle.reason = Some(reason);
    }
    Ok(idle)
}

struct AppHost<'a> {
    app: &'a tauri::AppHandle,
    job: &'a crate::knowledge::jobs::JobContext,
}

impl Host for AppHost<'_> {
    fn check(&self) -> Result<(), String> {
        self.job.check()
    }

    fn embed(&self, path: &str, content: &str) -> Result<(), String> {
        // Fetched per note so a long pause lets the idle model be unloaded.
        let state = self.app.state::<crate::AppState>();
        let engine = crate::get_embedding_engine(&state, self.app)?;
        let conn = crate::db::init_db(self.app)?;
        // Blocks first: the note vector is their mean, with no second inference.
        engine.generate_and_store_blocks(&conn, path, content)?;
        self.job.check()?;
        engine.generate_and_store(&conn, path, content)?;
        self.job.yield_background()?;
        // Gentle pacing keeps background backfill from spiking CPU thermals.
        std::thread::sleep(Duration::from_millis(25));
        Ok(())
    }

    fn blocked(&self) -> Option<String> {
        if power::on_battery() {
            Some("Paused while running on battery.".into())
        } else if power::input_idle().is_some_and(|idle| idle < IDLE_BEFORE_WORK) {
            Some("Paused while you are working.".into())
        } else {
            None
        }
    }

    fn wait(&self) -> Result<(), String> {
        self.job.yield_background()?;
        std::thread::sleep(Duration::from_millis(500));
        Ok(())
    }

    fn emit(&self, progress: &EmbeddingProgress) {
        let _ = self.app.emit(EMBEDDING_PROGRESS_CHANNEL, progress.clone());
    }
}

/// The body of the `EMBED_BACKFILL` job.
pub fn run_job(
    app: &tauri::AppHandle,
    job: &crate::knowledge::jobs::JobContext,
) -> Result<usize, String> {
    let conn = crate::db::init_db(app)?;
    // A model that cannot load is one error, not one failure per note.
    crate::get_embedding_engine(&app.state::<crate::AppState>(), app)?;
    run(&conn, &job.scope.vault_id, &AppHost { app, job })
}

/// Power and keyboard state. Only Windows reports them; elsewhere the backfill
/// never pauses for them.
mod power {
    use std::time::Duration;

    #[cfg(windows)]
    pub fn on_battery() -> bool {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: the structure is plain data filled by the call.
        unsafe {
            let mut status: SYSTEM_POWER_STATUS = std::mem::zeroed();
            GetSystemPowerStatus(&mut status) != 0 && status.ACLineStatus == 0
        }
    }

    /// Time since the last keyboard or mouse input.
    #[cfg(windows)]
    pub fn input_idle() -> Option<Duration> {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` carries its own size, as the call requires.
        unsafe {
            (GetLastInputInfo(&mut info) != 0).then(|| {
                Duration::from_millis(u64::from(GetTickCount().wrapping_sub(info.dwTime)))
            })
        }
    }

    #[cfg(not(windows))]
    pub fn on_battery() -> bool {
        false
    }

    #[cfg(not(windows))]
    pub fn input_idle() -> Option<Duration> {
        None
    }
}

#[cfg(test)]
#[path = "backfill_tests.rs"]
mod tests;
