//! Fast in-process PP-OCRv4 / RapidOCR ONNX engine with a clean tesseract fallback.
//!
//! The ONNX models are quantized (~18 MB total including the character
//! dictionary), downloaded on demand into `<app_cache>/ocr/ppocrv4/`, and
//! executed on the shared ONNX Runtime that Prism already ships. When the
//! models or runtime are unavailable (first run offline, unsupported host),
//! recognition falls back to an external `tesseract` binary.
use crate::{Error, Result};
use ndarray::Array4;
use ort::{GraphOptimizationLevel, Session};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

const DET_FILE: &str = "ch_PP-OCRv4_det_infer.onnx";
const REC_FILE: &str = "ch_PP-OCRv4_rec_infer.onnx";
const DICT_FILE: &str = "ppocr_keys_v1.txt";
const DET_SIZE: u64 = 4_745_517;
const REC_SIZE: u64 = 10_857_958;
const DET_SHA: &str = "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9";
const REC_SHA: &str = "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b";
const DET_URL: &str = "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx";
const REC_URL: &str = "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx";
const DICT_URL: &str =
    "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt";
/// Detection is run on images whose longest side is capped here and rounded
/// to a multiple of 32 (the PP-OCRv4 feature stride).
const DET_MAX_SIDE: u32 = 960;
const DET_THRESHOLD: f32 = 0.3;
const REC_HEIGHT: u32 = 48;
const REC_MAX_WIDTH: u32 = 640;

static ONNX_FAILED: AtomicBool = AtomicBool::new(false);
static MODEL_LOCK: Mutex<()> = Mutex::new(());
static DISABLE_WARNED: AtomicBool = AtomicBool::new(false);

/// Resolves `<app_cache>/ocr/ppocrv4/` without creating or downloading.
pub fn model_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PRISM_OCR_MODEL_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(cache) = std::env::var_os("PRISM_APP_CACHE") {
        return PathBuf::from(cache).join("ocr").join("ppocrv4");
    }
    crate::data_dir().join("cache").join("ocr").join("ppocrv4")
}

fn onnx_disabled() -> bool {
    std::env::var_os("PRISM_OCR_DISABLE_ONNX").is_some()
        || std::env::var("PRISM_OCR_BACKEND")
            .map(|v| v.eq_ignore_ascii_case("tesseract"))
            .unwrap_or(false)
}

fn file_sha256(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn file_matches(path: &Path, size: u64, sha: &str) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == size => {
            file_sha256(path).map(|actual| actual.eq_ignore_ascii_case(sha)).unwrap_or(false)
        }
        _ => false,
    }
}

fn models_ready(dir: &Path) -> bool {
    let dict = dir.join(DICT_FILE);
    file_matches(&dir.join(DET_FILE), DET_SIZE, DET_SHA)
        && file_matches(&dir.join(REC_FILE), REC_SIZE, REC_SHA)
        && std::fs::metadata(&dict).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

fn download_file(url: &str, destination: &Path, expected_size: u64, expected_sha: &str) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| Error::new("unavailable", "OCR model directory missing"))?;
    std::fs::create_dir_all(parent)?;
    crate::event(
        "progress",
        format!(
            "Downloading PP-OCRv4 model {} ({} MB)",
            destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            expected_size / (1024 * 1024)
        ),
    );
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(1_800))
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Prism/1.0 (RapidOCR model downloader)")
        .build()
        .map_err(|e| Error::new("unavailable", e))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|e| Error::new("unavailable", format!("OCR model download failed: {e}")))?;
    if !response.status().is_success() {
        return Err(Error::new(
            "unavailable",
            format!("OCR model download returned HTTP {}", response.status()),
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|e| Error::new("unavailable", format!("OCR model download interrupted: {e}")))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if expected_size > 0 && total > expected_size.saturating_add(1024) {
            return Err(Error::new("unavailable", "OCR model download exceeded expected size"));
        }
        hash.update(&buffer[..read]);
        temp.write_all(&buffer[..read])?;
    }
    temp.flush()?;
    if expected_size > 0 && total != expected_size {
        return Err(Error::new(
            "unavailable",
            format!("OCR model size mismatch: expected {expected_size}, got {total}"),
        ));
    }
    if !expected_sha.is_empty() {
        let actual = format!("{:x}", hash.finalize());
        if !actual.eq_ignore_ascii_case(expected_sha) {
            return Err(Error::new("unavailable", "OCR model checksum mismatch"));
        }
    }
    if total == 0 {
        return Err(Error::new("unavailable", "OCR model download was empty"));
    }
    if std::fs::symlink_metadata(destination).is_ok() {
        let _ = std::fs::remove_file(destination);
    }
    temp.persist(destination)
        .map_err(|e| Error::new("unavailable", format!("Could not store OCR model: {}", e.error)))?;
    Ok(())
}

fn ensure_models() -> Result<PathBuf> {
    let dir = model_dir();
    if models_ready(&dir) {
        return Ok(dir);
    }
    let _guard = MODEL_LOCK
        .lock()
        .map_err(|_| Error::new("unavailable", "OCR model lock poisoned"))?;
    if models_ready(&dir) {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir)?;
    if !file_matches(&dir.join(DET_FILE), DET_SIZE, DET_SHA) {
        download_file(DET_URL, &dir.join(DET_FILE), DET_SIZE, DET_SHA)?;
    }
    if !file_matches(&dir.join(REC_FILE), REC_SIZE, REC_SHA) {
        download_file(REC_URL, &dir.join(REC_FILE), REC_SIZE, REC_SHA)?;
    }
    let dict = dir.join(DICT_FILE);
    if !std::fs::metadata(&dict).map(|m| m.is_file() && m.len() > 0).unwrap_or(false) {
        download_file(DICT_URL, &dict, 0, "")?;
    }
    if !models_ready(&dir) {
        return Err(Error::new("unavailable", "OCR models failed verification after download"));
    }
    Ok(dir)
}

#[cfg(not(target_os = "linux"))]
fn runtime_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PRISM_ONNXRUNTIME_DLL").or_else(|| std::env::var_os("ORT_DYLIB_PATH")) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let names: &[&str] = if cfg!(target_os = "windows") {
        &["onnxruntime.dll"]
    } else if cfg!(target_os = "macos") {
        &["libonnxruntime.dylib"]
    } else {
        &["libonnxruntime.so"]
    };
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    if let Some(bin) = std::env::var_os("PRISM_INGEST_BIN") {
        if let Some(parent) = PathBuf::from(bin).parent() {
            roots.push(parent.to_path_buf());
        }
    }
    for root in roots {
        for name in names {
            for candidate in [
                root.join(name),
                root.join("onnxruntime").join(name),
                root.join("lib").join(name),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

static RUNTIME_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();

fn ensure_runtime() -> std::result::Result<(), String> {
    RUNTIME_INIT.get_or_init(|| {
        let init = || -> std::result::Result<(), String> {
            #[cfg(target_os = "linux")]
            {
                // Linux links the CPU runtime statically via ort-sys; there is
                // no dynamic library to load.
                ort::init()
                    .with_name("prism-ingest-ocr")
                    .commit()
                    .map_err(|e| e.to_string())
            }
            #[cfg(not(target_os = "linux"))]
            {
                let path = runtime_path()
                    .ok_or_else(|| "ONNX Runtime library was not found for OCR".to_string())?;
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::ffi::OsStrExt;
                    use std::sync::atomic::AtomicIsize;
                    use windows_sys::Win32::System::LibraryLoader::{
                        LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                    };
                    static PRELOAD: AtomicIsize = AtomicIsize::new(0);
                    if PRELOAD.load(Ordering::SeqCst) == 0 {
                        let wide: Vec<u16> =
                            path.as_os_str().encode_wide().chain(Some(0)).collect();
                        let handle = unsafe {
                            LoadLibraryExW(
                                wide.as_ptr(),
                                std::ptr::null_mut(),
                                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                                    | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                            )
                        };
                        if handle.is_null() {
                            return Err(format!(
                                "Could not load ONNX Runtime {}: {}",
                                path.display(),
                                std::io::Error::last_os_error()
                            ));
                        }
                        PRELOAD.store(handle as isize, Ordering::SeqCst);
                    }
                }
                ort::init_from(path.to_string_lossy())
                    .with_name("prism-ingest-ocr")
                    .commit()
                    .map_err(|e| e.to_string())
            }
        };
        std::panic::catch_unwind(init).unwrap_or_else(|_| Err("ONNX Runtime panicked while loading".into()))
    })
    .clone()
}

struct OnnxOcr {
    det: Session,
    det_input: String,
    rec: Session,
    rec_input: String,
    dict: Vec<String>,
    inference: Mutex<()>,
}

struct OnnxPool {
    workers: Vec<Arc<OnnxOcr>>,
    next: AtomicUsize,
}

static POOL: OnceLock<Mutex<Option<std::result::Result<Arc<OnnxPool>, String>>>> = OnceLock::new();

fn load_pool() -> std::result::Result<Arc<OnnxPool>, String> {
    let cell = POOL.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().map_err(|_| "OCR engine lock poisoned".to_string())?;
    if let Some(existing) = guard.as_ref() {
        return existing.clone();
    }
    let result = (|| -> std::result::Result<Arc<OnnxPool>, String> {
        ensure_runtime()?;
        let dir = ensure_models().map_err(|e| e.to_string())?;
        let dict_text = std::fs::read_to_string(dir.join(DICT_FILE)).map_err(|e| e.to_string())?;
        let dict: Vec<String> = dict_text
            .lines()
            .map(|line| line.trim_end_matches(['\r', '\n']).to_string())
            .collect();
        if dict.is_empty() {
            return Err("PP-OCRv4 dictionary is empty".into());
        }
        let workers = crate::budget().clamp(1, 4);
        let mut pool = Vec::with_capacity(workers);
        for _ in 0..workers {
            pool.push(Arc::new(OnnxOcr::load(&dir, &dict)?));
        }
        Ok(Arc::new(OnnxPool {
            workers: pool,
            next: AtomicUsize::new(0),
        }))
    })();
    *guard = Some(result.clone());
    result
}

impl OnnxOcr {
    fn load(dir: &Path, dict: &[String]) -> std::result::Result<Self, String> {
        let det = load_session(&dir.join(DET_FILE), 1)?;
        let det_input = det
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "x".to_string());
        let rec = load_session(&dir.join(REC_FILE), 1)?;
        let rec_input = rec
            .inputs
            .first()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "x".to_string());
        Ok(Self {
            det,
            det_input,
            rec,
            rec_input,
            dict: dict.to_vec(),
            inference: Mutex::new(()),
        })
    }

    fn recognize(&self, rgb: &image::RgbImage) -> std::result::Result<String, String> {
        let _lease = self.inference.lock().map_err(|_| "OCR inference lock poisoned".to_string())?;
        let boxes = self.detect(rgb)?;
        let mut lines = Vec::new();
        if boxes.is_empty() {
            if let Some(text) = self.recognize_crop(rgb)? {
                lines.push(text);
            }
        } else {
            for (x, y, w, h) in boxes {
                let x = x.min(rgb.width().saturating_sub(1));
                let y = y.min(rgb.height().saturating_sub(1));
                let w = w.min(rgb.width() - x).max(1);
                let h = h.min(rgb.height() - y).max(1);
                let crop = image::imageops::crop_imm(rgb, x, y, w, h).to_image();
                if let Some(text) = self.recognize_crop(&crop)? {
                    if !text.is_empty() {
                        lines.push(text);
                    }
                }
            }
        }
        Ok(clean_ocr_lines(&lines))
    }

    fn detect(&self, rgb: &image::RgbImage) -> std::result::Result<Vec<(u32, u32, u32, u32)>, String> {
        if rgb.width() == 0 || rgb.height() == 0 {
            return Ok(Vec::new());
        }
        let max_side = rgb.width().max(rgb.height()) as f32;
        let scale = (DET_MAX_SIDE as f32 / max_side).min(1.0);
        let resized_w = (((rgb.width() as f32 * scale) / 32.0).round() as u32 * 32).clamp(32, DET_MAX_SIDE);
        let resized_h = (((rgb.height() as f32 * scale) / 32.0).round() as u32 * 32).clamp(32, DET_MAX_SIDE);
        let resized = image::imageops::resize(
            rgb,
            resized_w,
            resized_h,
            image::imageops::FilterType::Triangle,
        );
        let mut data = Vec::with_capacity(3 * resized.width() as usize * resized.height() as usize);
        // NCHW, ImageNet normalization used by PaddleOCR detection.
        for channel in 0..3usize {
            for pixel in resized.pixels() {
                let value = pixel[channel] as f32 / 255.0;
                let mean = [0.485f32, 0.456, 0.406][channel];
                let std = [0.229f32, 0.224, 0.225][channel];
                data.push((value - mean) / std);
            }
        }
        let input = Array4::from_shape_vec(
            (1, 3, resized_h as usize, resized_w as usize),
            data,
        )
        .map_err(|e| format!("OCR det tensor shape: {e}"))?;
        let input_value = ort::Value::from_array(input).map_err(|e| e.to_string())?;
        let outputs = self
            .det
            .run(ort::inputs![self.det_input.as_str() => input_value].map_err(|e| e.to_string())?)
            .map_err(|e| format!("OCR detection inference failed: {e}"))?;
        let tensor = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("OCR detection output: {e}"))?;
        let shape: Vec<usize> = tensor.shape().to_vec();
        if shape.len() < 2 {
            return Ok(Vec::new());
        }
        let out_h = shape[shape.len() - 2];
        let out_w = shape[shape.len() - 1];
        if out_h == 0 || out_w == 0 {
            return Ok(Vec::new());
        }
        let values: Vec<f32> = tensor.iter().copied().take(out_h * out_w).collect();
        let min = values.iter().copied().fold(f32::INFINITY, f32::min);
        let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let needs_sigmoid = min < 0.0 || max > 1.0;
        let mask: Vec<bool> = values
            .iter()
            .map(|v| {
                let p = if needs_sigmoid {
                    1.0 / (1.0 + (-v).exp())
                } else {
                    *v
                };
                p >= DET_THRESHOLD
            })
            .collect();
        let sx = rgb.width() as f32 / out_w as f32;
        let sy = rgb.height() as f32 / out_h as f32;
        let mut seen = vec![false; mask.len()];
        let mut boxes = Vec::new();
        for start in 0..mask.len() {
            if !mask[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut queue = VecDeque::from([start]);
            let mut min_x = out_w;
            let mut max_x = 0usize;
            let mut min_y = out_h;
            let mut max_y = 0usize;
            let mut count = 0usize;
            while let Some(index) = queue.pop_front() {
                let y = index / out_w;
                let x = index % out_w;
                count += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= out_w as i32 || ny >= out_h as i32 {
                            continue;
                        }
                        let next = ny as usize * out_w + nx as usize;
                        if mask[next] && !seen[next] {
                            seen[next] = true;
                            queue.push_back(next);
                        }
                    }
                }
            }
            if count < 6 {
                continue;
            }
            let x0 = (min_x as f32 * sx).floor().max(0.0) as u32;
            let y0 = (min_y as f32 * sy).floor().max(0.0) as u32;
            let x1 = ((max_x + 1) as f32 * sx).ceil().min(rgb.width() as f32) as u32;
            let y1 = ((max_y + 1) as f32 * sy).ceil().min(rgb.height() as f32) as u32;
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let pad_x = ((x1 - x0) as f32 * 0.03).ceil() as u32 + 1;
            let pad_y = ((y1 - y0) as f32 * 0.08).ceil() as u32 + 1;
            let x0 = x0.saturating_sub(pad_x);
            let y0 = y0.saturating_sub(pad_y);
            let x1 = (x1 + pad_x).min(rgb.width());
            let y1 = (y1 + pad_y).min(rgb.height());
            if (x1 - x0) < 4 || (y1 - y0) < 4 {
                continue;
            }
            boxes.push((x0, y0, x1 - x0, y1 - y0));
        }
        // Reading order: top-to-bottom, then left-to-right within a line.
        boxes.sort_by_key(|(x, y, _, h)| (y / (*h).max(1), *x));
        Ok(boxes)
    }

    fn recognize_crop(&self, crop: &image::RgbImage) -> std::result::Result<Option<String>, String> {
        if crop.width() == 0 || crop.height() == 0 {
            return Ok(None);
        }
        let target_h = REC_HEIGHT;
        let width = ((crop.width() as f32 * target_h as f32 / crop.height() as f32).round() as u32)
            .clamp(8, REC_MAX_WIDTH);
        let resized = image::imageops::resize(
            crop,
            width,
            target_h,
            image::imageops::FilterType::Triangle,
        );
        let mut data = Vec::with_capacity(3 * width as usize * target_h as usize);
        for channel in 0..3usize {
            for pixel in resized.pixels() {
                let normalized = (pixel[channel] as f32 / 255.0 - 0.5) / 0.5;
                data.push(normalized);
            }
        }
        let input = Array4::from_shape_vec((1, 3, target_h as usize, width as usize), data)
            .map_err(|e| format!("OCR rec tensor shape: {e}"))?;
        let input_value = ort::Value::from_array(input).map_err(|e| e.to_string())?;
        let outputs = self
            .rec
            .run(ort::inputs![self.rec_input.as_str() => input_value].map_err(|e| e.to_string())?)
            .map_err(|e| format!("OCR recognition inference failed: {e}"))?;
        let tensor = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("OCR recognition output: {e}"))?;
        let shape: Vec<usize> = tensor.shape().to_vec();
        let values: Vec<f32> = tensor.iter().copied().collect();
        let text = decode_ctc_tensor(&shape, &values, &self.dict);
        Ok((!text.trim().is_empty()).then_some(text.trim().to_string()))
    }
}

fn load_session(path: &Path, threads: usize) -> std::result::Result<Session, String> {
    if !path.is_file() {
        return Err(format!("Missing OCR model {}", path.display()));
    }
    Session::builder()
        .map_err(|e| e.to_string())?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| e.to_string())?
        .with_intra_threads(threads)
        .map_err(|e| e.to_string())?
        .with_inter_threads(1)
        .map_err(|e| e.to_string())?
        .commit_from_file(path)
        .map_err(|e| format!("Could not load OCR model {}: {e}", path.display()))
}

/// CTC greedy decoding for a PP-OCR recognition tensor.
///
/// Handles both `[1, T, C]` and `[1, C, T]` layouts. Output class `0` is the
/// CTC blank; `1..=dict.len()` map into the dictionary and the trailing class
/// is a space (PaddleOCR's `use_space_char` convention).
pub fn decode_ctc_tensor(shape: &[usize], values: &[f32], dict: &[String]) -> String {
    if shape.len() < 2 || values.is_empty() {
        return String::new();
    }
    let classes = dict.len() + 2;
    // Handles `[T, C]` (a strip), `[1, T, C]` (PaddleOCR) and `[1, C, T]`.
    let (steps, class_dim, time_first) = match shape.len() {
        2 => (shape[0], shape[1], true),
        3 => {
            let (a, b) = (shape[1], shape[2]);
            if b == classes || b >= a {
                (a, b, true)
            } else if a == classes || a > b {
                (b, a, false)
            } else {
                (a, b, true)
            }
        }
        _ => return String::new(),
    };
    if steps == 0 || class_dim == 0 {
        return String::new();
    }
    if values.len() < steps * class_dim {
        return String::new();
    }
    let mut text = String::new();
    let mut previous = usize::MAX;
    for step in 0..steps {
        let mut best = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for class in 0..class_dim.min(classes) {
            let index = if time_first {
                step * class_dim + class
            } else {
                class * steps + step
            };
            let score = values.get(index).copied().unwrap_or(f32::NEG_INFINITY);
            if score > best_score {
                best_score = score;
                best = class;
            }
        }
        if best != 0 && best != previous {
            if best <= dict.len() {
                text.push_str(&dict[best - 1]);
            } else if best == dict.len() + 1 {
                text.push(' ');
            }
        }
        previous = best;
    }
    text
}

/// Collapses raw OCR lines and removes stray control characters.
pub fn clean_ocr_lines(lines: &[String]) -> String {
    let mut out = Vec::new();
    for line in lines {
        let cleaned: String = line
            .chars()
            .map(|ch| if ch.is_control() && ch != '\t' { ' ' } else { ch })
            .collect();
        let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !cleaned.is_empty() && out.last() != Some(&cleaned) {
            out.push(cleaned);
        }
    }
    out.join("\n")
}

fn try_onnx(path: &Path) -> std::result::Result<String, String> {
    if onnx_disabled() || ONNX_FAILED.load(Ordering::SeqCst) {
        return Err("ONNX OCR disabled".into());
    }
    if let Err(error) = load_pool() {
        ONNX_FAILED.store(true, Ordering::SeqCst);
        return Err(error);
    }
    let pool = {
        let cell = POOL.get_or_init(|| Mutex::new(None));
        let guard = cell.lock().map_err(|_| "OCR engine lock poisoned".to_string())?;
        match guard.as_ref() {
            Some(Ok(pool)) => pool.clone(),
            Some(Err(error)) => return Err(error.clone()),
            None => return Err("OCR engine unavailable".into()),
        }
    };
    let image = image::open(path)
        .map_err(|e| format!("Could not decode image {}: {e}", path.display()))?
        .to_rgb8();
    let index = pool.next.fetch_add(1, Ordering::Relaxed);
    let worker = &pool.workers[index % pool.workers.len()];
    worker.recognize(&image)
}

/// Runs the tesseract fallback (external persistent executable on PATH or the
/// staged runtime directory).
pub fn recognize_tesseract(path: &Path) -> Result<String> {
    let mut cmd = std::process::Command::new(crate::process::binary("tesseract"));
    cmd.arg(path).args(["stdout", "--psm", "3"]);
    if std::env::var_os("PRISM_INGEST_BIN").is_some() {
        if let Ok(language) = crate::assets::model("eng.traineddata") {
            if let Some(parent) = language.parent() {
                cmd.arg("--tessdata-dir").arg(parent).args(["-l", "eng"]);
            }
        }
    }
    let bytes = crate::process::run(&mut cmd, Duration::from_secs(90), 16 * 1024 * 1024)?;
    let text = String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .trim()
        .to_owned();
    if text.is_empty() {
        Err(Error::new("quality", "OCR returned no text"))
    } else {
        Ok(text)
    }
}

/// Recognizes text in an image file. ONNX PP-OCRv4 is tried first; when the
/// model/runtime is unavailable or offline, tesseract is used instead.
pub fn recognize_image(path: &Path) -> Result<String> {
    match try_onnx(path) {
        Ok(text) if !text.trim().is_empty() => return Ok(text.trim().to_owned()),
        Ok(_) => {
            // Image decoded and ran but contained no confident text; falling
            // through to tesseract can still recover faint content.
            if !DISABLE_WARNED.swap(true, Ordering::SeqCst) {
                crate::event("diagnostic", "ONNX OCR returned no text; falling back to tesseract");
            }
        }
        Err(error) => {
            if !DISABLE_WARNED.swap(true, Ordering::SeqCst) && !onnx_disabled() {
                crate::event("diagnostic", format!("ONNX OCR unavailable ({error}); using tesseract fallback"));
            }
        }
    }
    recognize_tesseract(path).map(|text| clean_ocr_lines(&[text]))
}

/// Like [`recognize_image`], but accepts an empty image (no text) as success.
/// Used for video keyframes where most frames carry no on-screen text.
pub fn recognize_image_allow_empty(path: &Path) -> String {
    match try_onnx(path) {
        Ok(text) => clean_ocr_lines(&[text]),
        Err(_) => recognize_tesseract(path).map(|text| clean_ocr_lines(&[text])).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_decode_collapses_blanks_and_repeats() {
        let dict: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        // classes = 5: 0 blank, 1 a, 2 b, 3 c, 4 space
        let make = |seq: &[usize]| -> (Vec<usize>, Vec<f32>) {
            let mut values = vec![0.0f32; seq.len() * 5];
            for (t, &c) in seq.iter().enumerate() {
                values[t * 5 + c] = 1.0;
            }
            (vec![1, seq.len(), 5], values)
        };
        let (shape, values) = make(&[1, 1, 0, 1, 2, 2, 0, 4, 3]);
        assert_eq!(decode_ctc_tensor(&shape, &values, &dict), "aab c");
        let (shape, values) = make(&[2, 2, 2]);
        assert_eq!(decode_ctc_tensor(&shape, &values, &dict), "b");
    }

    #[test]
    fn clean_lines_dedups_and_strips_control_chars() {
        assert_eq!(
            clean_ocr_lines(&["  Hello   world ".into(), "Hello world".into(), "\u{0007}Next".into()]),
            "Hello world\nNext"
        );
    }
}
