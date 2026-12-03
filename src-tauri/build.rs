/// Locate the Cargo profile directory (e.g. `target/release`) from `OUT_DIR`.
///
/// Cargo used to emit `target/<profile>/build/<crate>-<hash>/out`, so three
/// ancestors landed on the profile dir. Cargo 1.100 changed the layout to
/// `target/<profile>/build/<crate>/<hash>/out`, which makes that arithmetic
/// resolve to `target/<profile>/build` and silently stages runtime files into
/// the wrong directory. Walk up to the nearest `build` directory instead, which
/// works for both layouts and for custom `CARGO_TARGET_DIR` values.
fn profile_dir() -> std::path::PathBuf {
  let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
  out
    .ancestors()
    .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
    .and_then(|build| build.parent())
    .map(|profile| profile.to_path_buf())
    .unwrap_or_else(|| panic!("Could not locate the Cargo profile directory from {}", out.display()))
}

fn main() {
  // ort links against ONNX Runtime using @rpath. Tauri places bundled
  // dynamic libraries in Contents/Frameworks, so make that directory part
  // of the executable's runtime search path on macOS.
  #[cfg(target_os = "macos")]
  println!("cargo:rustc-link-arg-bin=app=-Wl,-rpath,@loader_path/../Frameworks");

  // `tauri dev` never performs the release bundle step that places
  // libonnxruntime.dylib next to the executable, so a debug binary would
  // dlopen-fail (and ort panics on load failure). Stage the locally prepared
  // release dylib next to the debug binary when it exists. A stale/broken
  // entry (e.g. a symlink into a wiped /tmp from an older setup) is replaced.
  println!("cargo:rerun-if-changed=onnxruntime/libonnxruntime.dylib");
  if std::env::var("PROFILE").as_deref() == Ok("debug")
    && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
  {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("Cargo manifest dir"));
    let source = manifest.join("onnxruntime/libonnxruntime.dylib");
    if source.is_file() {
      let dest = profile_dir().join("libonnxruntime.dylib");
      let stale = match std::fs::symlink_metadata(&dest) {
        Err(_) => true, // missing
        Ok(meta) => {
          if meta.file_type().is_symlink() && std::fs::read(&dest).is_err() {
            true // broken symlink (e.g. into a cleaned /tmp)
          } else {
            // Replace when sizes differ; a valid identical copy is left alone.
            std::fs::metadata(&source).map(|m| m.len()).ok()
              != std::fs::metadata(&dest).map(|m| m.len()).ok()
          }
        }
      };
      if stale {
        let _ = std::fs::remove_file(&dest);
        match std::fs::copy(&source, &dest) {
          Ok(_) => println!("cargo:warning=staged libonnxruntime.dylib next to the debug binary"),
          Err(e) => println!("cargo:warning=could not stage libonnxruntime.dylib for dev: {e}"),
        }
      }
    }
  }

  // Explicit Windows staging avoids ort-sys's cached/default 1.17 DLL.
  if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let source = manifest.join("onnxruntime/onnxruntime.dll");
    println!("cargo:rerun-if-changed={}", source.parent().unwrap().display());
    println!("cargo:rerun-if-changed=../scripts/verify-onnxruntime.py");
    assert!(source.is_file(), "Stage ONNX Runtime 1.18.1 at src-tauri/onnxruntime/onnxruntime.dll before building Windows");
    // A Scheduled Task or CI service does not inherit the interactive user's
    // PATH, so a bare `python` lookup fails even with Python installed. Try the
    // usual launchers, then the standard install locations.
    let mut candidates: Vec<std::path::PathBuf> = vec![
      std::path::PathBuf::from("python"),
      std::path::PathBuf::from("py"),
      std::path::PathBuf::from("python3"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
      for version in ["Python314", "Python313", "Python312", "Python311"] {
        candidates.push(
          std::path::PathBuf::from(&local)
            .join("Programs")
            .join("Python")
            .join(version)
            .join("python.exe"),
        );
      }
    }
    if let Ok(program_files) = std::env::var("ProgramFiles") {
      for version in ["Python314", "Python313", "Python312", "Python311"] {
        candidates.push(
          std::path::PathBuf::from(&program_files)
            .join(version)
            .join("python.exe"),
        );
      }
    }
    let script = manifest.join("../scripts/verify-onnxruntime.py");
    let mut ran = false;
    let mut last_error = String::from("no Python candidate found");
    for candidate in &candidates {
      let mut command = std::process::Command::new(candidate);
      // `py` needs -3 to select Python 3.
      if candidate.file_name().and_then(|name| name.to_str()) == Some("py") {
        command.arg("-3");
      }
      let output = match command.arg(&script).arg(&source).output() {
        Ok(output) => output,
        Err(error) => {
          last_error = format!("{}: {error}", candidate.display());
          continue;
        }
      };
      // A launcher that exists but cannot run Python 3 also fails here.
      if !output.status.success() {
        last_error = format!(
          "{}: {}",
          candidate.display(),
          String::from_utf8_lossy(&output.stderr).trim()
        );
        continue;
      }
      ran = true;
      break;
    }
    assert!(
      ran,
      "Python is required to validate the Windows ONNX Runtime; tried python, py, python3 and the standard install paths. Last error: {last_error}"
    );
    let destination = profile_dir().join("onnxruntime");
    std::fs::create_dir_all(&destination).expect("Create ONNX runtime directory");
    let mut staged = 0usize;
    for entry in std::fs::read_dir(source.parent().unwrap()).expect("Read runtime bundle") {
      let path = entry.expect("Read runtime file").path();
      if path.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("dll")) {
        println!("cargo:rerun-if-changed={}", path.display());
        std::fs::copy(&path, destination.join(path.file_name().unwrap())).expect("Stage runtime dependency");
        staged += 1;
      }
    }
    // A silent miss here means the packaged app cannot load embeddings at
    // runtime, so fail the build instead of shipping a broken bundle.
    assert!(staged > 0, "Staged no Windows runtime DLLs into {}", destination.display());
    assert!(
      destination.join("onnxruntime.dll").is_file(),
      "onnxruntime.dll did not land in {}",
      destination.display()
    );
  }

  tauri_build::build()
}
