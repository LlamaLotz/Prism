//! Commands that do blocking work run here, off the window (main) thread.
//! Tauri runs a command that is not `async` on that thread, so a lock, a
//! database or a slow disk in one of them freezes the window.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

static WRITING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// One write in progress; [`drain`] waits for it.
pub(crate) struct Writing;

impl Writing {
    fn start() -> Self {
        *WRITING.0.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Writing
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        *WRITING.0.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
        WRITING.1.notify_all();
    }
}

/// For a command that offloads its own write: hold the value until it ends, and
/// [`drain`] waits for it as for [`write`].
pub(crate) fn writing() -> Writing {
    Writing::start()
}

/// Runs a command body that changes nothing on a blocking thread.
pub(crate) async fn read<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Runs a command body that writes. A blocking thread is killed when the
/// process exits, so the exit waits for it (see [`drain`]); on the main thread
/// the same body could not be interrupted by closing the window.
pub(crate) async fn write<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let writing = Writing::start();
    read(move || {
        let _writing = writing;
        work()
    })
    .await
}

/// Waits until every [`write`] has ended, or `limit` has passed. Returns
/// whether all of them ended.
pub(crate) fn drain(limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut active = WRITING.0.lock().unwrap_or_else(|p| p.into_inner());
    while *active > 0 {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        active = WRITING
            .1
            .wait_timeout(active, left)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Commands that stay on the window thread. Each only touches memory or
    /// opens a native dialog; none may take `operations::lock()`, open the
    /// database or read a file.
    const ON_MAIN_THREAD: &[&str] = &[
        // Native dialogs.
        "select_file",
        "select_files",
        "select_folder",
        "select_ingest_folder",
        // Constants.
        "agent_list_tools", // also reads the active scope from memory
        "auth_capabilities",
        "setup_omniroute_environment",
        // In-memory maps behind locks that are only held for map access.
        "cancel_model_request_command",
        "list_approvals",
        "research_close",
        "resolve_approval",
        // Exists only in the settings smoke build; ends the process.
        "smoke_done",
    ];

    fn commands_without_async(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                commands_without_async(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                let mut lines = source.lines().map(str::trim);
                while let Some(line) = lines.next() {
                    if !line.starts_with("#[tauri::command") {
                        continue;
                    }
                    let signature = lines
                        .find(|l| l.contains("fn "))
                        .expect("a command attribute is followed by a function");
                    if !signature.contains("async fn ") {
                        let name = signature.split("fn ").nth(1).unwrap();
                        let name = name.split(['(', '<']).next().unwrap();
                        found.push(name.to_string());
                    }
                }
            }
        }
    }

    #[test]
    fn only_listed_commands_run_on_the_window_thread() {
        let mut found = Vec::new();
        commands_without_async(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        found.sort();
        let mut allowed: Vec<String> = ON_MAIN_THREAD.iter().map(|s| s.to_string()).collect();
        allowed.sort();
        assert_eq!(
            found, allowed,
            "a command that is not `async` freezes the window while it works; \
             run its body through `offload::read` or `offload::write`"
        );
    }

    /// A command future returns to the window thread at once, however long the
    /// body waits for the mutation lock.
    #[test]
    fn a_held_mutation_lock_does_not_block_the_caller() {
        let (locked, is_locked) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = crate::knowledge::operations::lock().unwrap();
            locked.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        is_locked.recv().unwrap();
        let started = Instant::now();
        let waiting = write(|| {
            let _guard = crate::knowledge::operations::lock()?;
            Ok(())
        });
        tauri::async_runtime::block_on(async {
            let mut waiting = std::pin::pin!(waiting);
            let first = std::future::poll_fn(|cx| {
                std::task::Poll::Ready(std::future::Future::poll(waiting.as_mut(), cx))
            })
            .await;
            assert!(first.is_pending());
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "the caller waited {:?}",
                started.elapsed()
            );
            waiting.await.unwrap();
        });
        assert!(started.elapsed() >= Duration::from_millis(1500));
        holder.join().unwrap();
    }

    /// Commands that were `async` before and write notes, settings or the
    /// index. Closing the window must not kill them half way.
    const EXIT_WAITS_FOR: &[&str] = &[
        "add_denied_link",
        "agent_resolve_pending",
        "append_chat_message",
        "apply_note_split",
        "cancel_knowledge_job",
        "create_chat_session",
        "delete_chat_session",
        "duplicate_note",
        "finish_note_save",
        "index_note",
        "record_note_version",
        "relocate_vault_entry",
        "remove_denied_link",
        "rename_chat_session",
        "replace_chat_transcript",
        "save_runtime_config",
        "study_request",
        "study_save_as_note",
        "unlink_notebook_session",
        "web_search_mcp_set_enabled",
        "write_file",
    ];

    fn sources(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    #[test]
    fn exit_waits_for_every_user_write() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let untracked: Vec<&str> = EXIT_WAITS_FOR
            .iter()
            .copied()
            .filter(|name| {
                let signature = format!("async fn {name}(");
                let body = files
                    .iter()
                    .find_map(|source| source.split_once(&signature))
                    .unwrap_or_else(|| panic!("no command {name}"))
                    .1;
                // Up to the next command of the file.
                let body = body.split("#[tauri::command").next().unwrap();
                // `offload::write` or a guard from `offload::writing`.
                !body.contains("offload::writ")
            })
            .collect();
        assert!(untracked.is_empty(), "exit does not wait for {untracked:?}");
    }

    /// A protocol registered the plain way answers on the window thread.
    #[test]
    fn media_requests_are_not_answered_on_the_window_thread() {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        // Split so that this file does not contain it.
        let blocking = [".register_uri_scheme", "_protocol("].concat();
        assert!(files.iter().all(|source| !source.contains(&blocking)));
    }

    #[test]
    fn exit_waits_for_writes_but_not_for_ever() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let writing = Writing::start();
        let writer = std::thread::spawn(move || {
            held.recv().unwrap();
            drop(writing);
        });
        assert!(!drain(Duration::from_millis(50)));
        release.send(()).unwrap();
        // Other tests may be writing at the same time.
        assert!(drain(Duration::from_secs(60)));
        writer.join().unwrap();
    }
}
