/// Serializes tests that mutate the process-global `PRISM_INGEST_YT_DLP`.
#[cfg(unix)]
static YT_DLP_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
const YT_DLP_ENV_KEY: &str = "PRISM_INGEST_YT_DLP";

/// Restores `PRISM_INGEST_YT_DLP` on drop, including during panic unwinding.
#[cfg(unix)]
struct EnvGuard {
    previous: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl EnvGuard {
    fn set(value: impl AsRef<std::ffi::OsStr>) -> Self {
        let previous = std::env::var_os(YT_DLP_ENV_KEY);
        std::env::set_var(YT_DLP_ENV_KEY, value);
        Self { previous }
    }
}

#[cfg(unix)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(YT_DLP_ENV_KEY, value),
            None => std::env::remove_var(YT_DLP_ENV_KEY),
        }
    }
}

/// Fixture-driven YouTube tests: a fake yt-dlp serves metadata so no network
/// or real downloader is needed.
#[cfg(unix)]
#[test]
fn auto_mode_uses_clean_captions_without_downloading_audio() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        os::unix::fs::PermissionsExt,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        thread,
        time::{Duration, Instant},
    };
    let _lock = YT_DLP_ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let d = tempfile::tempdir().unwrap();
    let words = "caption ".repeat(60);
    let payload = serde_json::json!({
        "events": [{"tStartMs": 0, "dDurationMs": 5000, "segs": [{"utf8": words}]}]
    })
    .to_string();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let address = server.local_addr().unwrap();
    let server_payload = payload.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server_handle = thread::spawn(move || {
        let began = Instant::now();
        while !server_stop.load(Ordering::Relaxed) && began.elapsed() < Duration::from_secs(10) {
            match server.accept() {
                Ok((mut stream, _)) => {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request);
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        server_payload.len(),
                        server_payload
                    );
                    let _ = stream.write_all(reply.as_bytes());
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
    });
    let meta = d.path().join("meta.json");
    std::fs::write(
        &meta,
        serde_json::json!({
            "title": "Auto caption fixture",
            "duration": 120.0,
            "subtitles": {"en": [{"ext": "json3", "url": format!("http://{address}/cap.json3")}]},
            "automatic_captions": {}
        })
        .to_string(),
    )
    .unwrap();
    // Any media-download attempt fails loudly; only metadata dumps are served.
    let tool = d.path().join("yt-dlp-fixture");
    std::fs::write(
        &tool,
        format!(
            "#!/bin/sh\nif printf '%s' \"$*\" | grep -q dump-single-json; then cat '{}'; else echo 'unexpected download' >&2; exit 1; fi\n",
            meta.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _env = EnvGuard::set(&tool);
    let result = prism_ingest::youtube::extract_with(
        "https://www.youtube.com/watch?v=auto-fixture",
        "yt-dlp",
        d.path(),
        prism_ingest::cli::VideoVisual::Off,
        None,
    );
    // Release the accept loop before joining so an early failure never waits 10s.
    stop.store(true, Ordering::Relaxed);
    let _ = server_handle.join();
    let extraction =
        result.expect("auto mode should use native captions without downloading audio");
    assert_eq!(extraction.engine, "yt-dlp Native");
    assert_eq!(extraction.kind, "youtube");
    assert!(extraction.body.contains("caption"));
}
#[cfg(unix)]
#[test]
fn explicit_captions_without_subtitles_fails_fast() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = YT_DLP_ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let d = tempfile::tempdir().unwrap();
    let meta = d.path().join("meta.json");
    std::fs::write(&meta, r#"{"title":"Fixture video","duration":120.0}"#).unwrap();
    // Any media-download attempt exits 1; only metadata dumps are served.
    let tool = d.path().join("yt-dlp-fixture");
    std::fs::write(
        &tool,
        format!(
            "#!/bin/sh\nif printf '%s' \"$*\" | grep -q dump-single-json; then cat '{}'; else echo 'unexpected download' >&2; exit 1; fi\n",
            meta.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _env = EnvGuard::set(&tool);
    let result = prism_ingest::youtube::extract(
        "https://www.youtube.com/watch?v=fixture",
        "captions",
        d.path(),
    );
    // Must be a fallback-eligible quality error, not a slow download attempt.
    let err = result.unwrap_err();
    assert_eq!(err.kind, "quality");
    assert!(err.message.contains("captions"));
}
