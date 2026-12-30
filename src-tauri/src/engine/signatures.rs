//! Binary vector signatures: the candidate stage of semantic search.
//!
//! A signature is the sign pattern of a vector after a fixed pseudo-random
//! rotation; the Hamming distance between two signatures tracks the angle
//! between the vectors. Signatures live in a memory-mapped file per vault plus
//! a small in-memory delta, so a million notes cost mapped pages instead of
//! heap. They only nominate candidates: callers re-rank with exact vectors, so
//! a stale or reused key can lose recall but never produce a wrong score.
//!
//! File layout (little endian): a 256-byte header, then `count` records of
//! `key: u64` followed by `bits / 64` signature words. A new generation is
//! written beside the old one and a pointer file is swapped atomically, because
//! Windows cannot replace a mapped file.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use memmap2::Mmap;

/// Signature width of a note vector.
pub const NOTE_BITS: usize = 768;
/// Signature width of a block vector. 256 bits lose too many neighbours among
/// millions of blocks, however large the candidate pool.
pub const BLOCK_BITS: usize = 768;

const MAGIC: &[u8; 8] = b"PRSMSIG1";
const VERSION: u32 = 1;
const HEADER: usize = 256;
const MODEL_AT: usize = 96;
/// Change watermarks kept in the header, one per source table.
pub const MARKS: usize = 3;
/// The delta is folded into a new generation beyond this many entries (or a
/// twentieth of the file, whichever is larger).
const MERGE_MIN: usize = 4_096;
const SCAN_THREADS: usize = 4;
/// Unused files younger than this may belong to another running process.
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(3600);
/// Records below this count are scanned on the calling thread.
const PARALLEL_MIN: usize = 20_000;

/// How far a source table has been folded into the signatures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    /// Rows with `updated_at >= since` have not been seen.
    pub since: i64,
    /// Rows with a larger rowid have not been seen.
    pub rowid: i64,
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// `bits` components of `vector` after random sign flips and a Walsh-Hadamard
/// transform (a cheap random rotation).
fn rotate(vector: &[f32], bits: usize) -> Vec<f32> {
    let size = vector.len().next_power_of_two().max(2);
    let mut out = Vec::with_capacity(bits);
    let mut buffer = vec![0.0f32; size];
    let mut round = 0u64;
    while out.len() < bits {
        for (i, slot) in buffer.iter_mut().enumerate() {
            let value = vector.get(i).copied().unwrap_or(0.0);
            let flip = splitmix((round << 32) | i as u64) & 1 == 1;
            *slot = if flip { -value } else { value };
        }
        let mut half = 1;
        while half < size {
            for pair in buffer.chunks_mut(half * 2) {
                let (low, high) = pair.split_at_mut(half);
                for (a, b) in low.iter_mut().zip(high) {
                    (*a, *b) = (*a + *b, *a - *b);
                }
            }
            half *= 2;
        }
        out.extend(buffer.iter().take(bits - out.len()));
        round += 1;
    }
    out
}

fn signs(rotated: &[f32]) -> Vec<u64> {
    let mut out = vec![0u64; rotated.len() / 64];
    for (bit, value) in rotated.iter().enumerate() {
        if *value > 0.0 {
            out[bit / 64] |= 1 << (bit % 64);
        }
    }
    out
}

/// Signature of `vector`: one bit per rotated component.
pub fn signature(vector: &[f32], bits: usize) -> Vec<u64> {
    signs(&rotate(vector, bits))
}

/// A query prepared for both stages: its own signature for the Hamming scan,
/// and its rotated components to re-score the survivors. The second score keeps
/// the query unquantized: the sum of its components signed by the document's
/// bits, read from a table of every byte value.
pub struct Probe {
    signature: Vec<u64>,
    table: Vec<f32>,
    /// Sum of the rotated components, and what turns a signed sum into a cosine.
    total: f32,
    scale: f32,
}

impl Probe {
    pub fn new(vector: &[f32], bits: usize) -> Self {
        let rotated = rotate(vector, bits);
        let mut table = vec![0.0f32; bits / 8 * 256];
        for (entries, parts) in table.chunks_exact_mut(256).zip(rotated.chunks_exact(8)) {
            // Set bits add their component; the rest of the signed sum is the
            // same for every document.
            for byte in 1..256usize {
                let bit = byte.trailing_zeros() as usize;
                entries[byte] = entries[byte & (byte - 1)] + parts[bit];
            }
        }
        // For random directions, E[sign(r.d) (r.q)] = sqrt(2/pi) |r.q| cos, so
        // the signed sum over `bits` components estimates the cosine once
        // divided by sqrt(2/pi) * |rotated query| * sqrt(bits).
        let norm = rotated.iter().map(|x| x * x).sum::<f32>().sqrt();
        let spread = (2.0 / std::f32::consts::PI).sqrt() * norm * (bits as f32).sqrt();
        Probe {
            signature: signs(&rotated),
            table,
            total: rotated.iter().sum(),
            scale: if spread > 0.0 { 1.0 / spread } else { 0.0 },
        }
    }

    /// Estimated cosine for a second-stage score, comparable between probes.
    fn cosine(&self, score: f32) -> f32 {
        (2.0 * score - self.total) * self.scale
    }

    fn score(&self, document: &[u64]) -> f32 {
        let mut score = 0.0;
        for (word, tables) in document.iter().zip(self.table.chunks_exact(8 * 256)) {
            for (byte, entries) in word.to_le_bytes().iter().zip(tables.chunks_exact(256)) {
                score += entries[usize::from(*byte)];
            }
        }
        score
    }
}

fn mix(hash: u64, words: &[u64]) -> u64 {
    words.iter().fold(hash, |hash, word| {
        (hash ^ word).wrapping_mul(0x100_0000_01b3).rotate_left(23)
    })
}

const CHECKSUM_SEED: u64 = 0xcbf2_9ce4_8422_2325;

struct Base {
    map: Mmap,
    count: usize,
}

impl Base {
    fn words(&self) -> &[u64] {
        // The mapping is page aligned and the header is a multiple of 8 bytes,
        // so the prefix is always empty.
        let (prefix, words, _) = unsafe { self.map[HEADER..].align_to::<u64>() };
        debug_assert!(prefix.is_empty());
        words
    }
}

/// What a file must have been written for to be usable.
#[derive(Clone, Debug)]
pub struct Format {
    /// File stem: `notes` or `blocks`.
    pub name: &'static str,
    pub bits: usize,
    pub dims: usize,
    pub model: String,
}

impl Format {
    fn words(&self) -> usize {
        self.bits / 64
    }

    fn header(&self, count: u64, checksum: u64, marks: &[Mark; MARKS]) -> [u8; HEADER] {
        let mut header = [0u8; HEADER];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(self.bits as u32).to_le_bytes());
        header[16..20].copy_from_slice(&(self.dims as u32).to_le_bytes());
        header[24..32].copy_from_slice(&count.to_le_bytes());
        header[32..40].copy_from_slice(&checksum.to_le_bytes());
        for (i, mark) in marks.iter().enumerate() {
            let at = 40 + i * 16;
            header[at..at + 8].copy_from_slice(&mark.since.to_le_bytes());
            header[at + 8..at + 16].copy_from_slice(&mark.rowid.to_le_bytes());
        }
        let model = self.model.as_bytes();
        let len = model.len().min(HEADER - MODEL_AT - 4);
        header[MODEL_AT..MODEL_AT + 4].copy_from_slice(&(len as u32).to_le_bytes());
        header[MODEL_AT + 4..MODEL_AT + 4 + len].copy_from_slice(&model[..len]);
        header
    }

    fn open(&self, path: &Path) -> Result<(Base, [Mark; MARKS]), String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        // Generations are never modified after the pointer names them.
        let map = unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())?;
        if map.len() < HEADER {
            return Err("truncated header".into());
        }
        let u64_at = |at: usize| u64::from_le_bytes(map[at..at + 8].try_into().unwrap());
        let checksum = u64_at(32);
        let count = u64_at(24) as usize;
        let mut marks = [Mark::default(); MARKS];
        for (i, mark) in marks.iter_mut().enumerate() {
            *mark = Mark {
                since: u64_at(40 + i * 16) as i64,
                rowid: u64_at(48 + i * 16) as i64,
            };
        }
        let expected = self.header(count as u64, checksum, &marks);
        if expected[..] != map[..HEADER] {
            return Err("written by another version or model".into());
        }
        let record = (1 + self.words()) * 8;
        if count.checked_mul(record) != Some(map.len() - HEADER) {
            return Err("length does not match the record count".into());
        }
        let base = Base { map, count };
        if mix(CHECKSUM_SEED, base.words()) != checksum {
            return Err("checksum mismatch".into());
        }
        Ok((base, marks))
    }
}

/// Streams records into a new generation; nothing is visible until `publish`.
pub struct Writer {
    format: Format,
    dir: PathBuf,
    temp: PathBuf,
    /// Taken when the file is sealed.
    file: Option<BufWriter<File>>,
    count: u64,
    checksum: u64,
}

impl Writer {
    pub fn create(dir: &Path, format: &Format) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let temp = dir.join(format!("{}.{}.tmp", format.name, uuid::Uuid::new_v4()));
        let mut file = BufWriter::new(File::create(&temp).map_err(|e| e.to_string())?);
        file.write_all(&[0u8; HEADER]).map_err(|e| e.to_string())?;
        Ok(Writer {
            format: format.clone(),
            dir: dir.to_path_buf(),
            temp,
            file: Some(file),
            count: 0,
            checksum: CHECKSUM_SEED,
        })
    }

    pub fn push(&mut self, key: u64, signature: &[u64]) -> Result<(), String> {
        self.checksum = mix(mix(self.checksum, &[key]), signature);
        let file = self.file.as_mut().ok_or("generation already sealed")?;
        for word in std::iter::once(&key).chain(signature) {
            file.write_all(&word.to_le_bytes())
                .map_err(|e| e.to_string())?;
        }
        self.count += 1;
        Ok(())
    }

    /// Writes the header and syncs; returns the finished generation file, which
    /// no reader uses until the pointer names it.
    fn seal(mut self, marks: &[Mark; MARKS]) -> Result<PathBuf, String> {
        let header = self.format.header(self.count, self.checksum, marks);
        let mut file = self.file.take().ok_or("generation already sealed")?;
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(&header))
            .map_err(|e| e.to_string())?;
        let file = file.into_inner().map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let generation = generations(&self.dir, self.format.name)
            .into_iter()
            .map(|(generation, _)| generation)
            .max()
            .unwrap_or(0)
            + 1;
        let path = self
            .dir
            .join(format!("{}.{generation}.sig", self.format.name));
        std::fs::rename(&self.temp, &path).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A sealed generation has been renamed away already.
        self.file = None;
        let _ = std::fs::remove_file(&self.temp);
    }
}

/// Removes temp files and unnamed generations that a crash or a failed build
/// left behind, once they are old enough to be nobody's work in progress.
fn remove_leftovers(dir: &Path, name: &str) {
    let current = std::fs::read_to_string(pointer_path(dir, name)).unwrap_or_default();
    let prefix = format!("{name}.");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        let unused = file.starts_with(&prefix)
            && (file.ends_with(".tmp") || (file.ends_with(".sig") && file != current.trim()));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > LEFTOVER_AGE);
        if unused && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn pointer_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.ptr"))
}

fn swap_pointer(dir: &Path, name: &str, target: &Path) -> Result<(), String> {
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid generation name")?;
    let temp = dir.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temp, file_name).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, pointer_path(dir, name)).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.to_string()
    })
}

fn generations(dir: &Path, name: &str) -> Vec<(u64, PathBuf)> {
    let prefix = format!("{name}.");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name();
            let generation = file
                .to_str()?
                .strip_prefix(&prefix)?
                .strip_suffix(".sig")?
                .parse()
                .ok()?;
            Some((generation, entry.path()))
        })
        .collect()
}

/// Signatures of one vault and kind: the mapped generation plus the delta of
/// keys changed since it was written (`None` marks a deleted key).
pub struct Store {
    format: Format,
    dir: Option<PathBuf>,
    base: Option<Base>,
    delta: HashMap<u64, Option<Box<[u64]>>>,
    pub marks: [Mark; MARKS],
}

impl Store {
    /// A store without files, for in-memory databases.
    pub fn memory(format: Format) -> Self {
        Store {
            format,
            dir: None,
            base: None,
            delta: HashMap::new(),
            marks: [Mark::default(); MARKS],
        }
    }

    /// Opens the current generation in `dir`. The second value says why there
    /// is none and the store must be rebuilt.
    pub fn open(dir: &Path, format: Format) -> (Self, Option<String>) {
        let mut store = Store::memory(format);
        store.dir = Some(dir.to_path_buf());
        remove_leftovers(dir, store.format.name);
        let loaded = std::fs::read_to_string(pointer_path(dir, store.format.name))
            .map_err(|_| "no signature file yet".to_string())
            .and_then(|name| store.format.open(&dir.join(name.trim())));
        match loaded {
            Ok((base, marks)) => {
                store.base = Some(base);
                store.marks = marks;
                (store, None)
            }
            Err(reason) => (store, Some(reason)),
        }
    }

    pub fn format(&self) -> &Format {
        &self.format
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Records in the file plus delta entries (an upper bound of live keys).
    pub fn len(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.count) + self.delta.len()
    }

    pub fn set(&mut self, key: u64, signature: Vec<u64>) {
        self.delta.insert(key, Some(signature.into_boxed_slice()));
    }

    pub fn remove(&mut self, key: u64) {
        if self.base.is_some() {
            self.delta.insert(key, None);
        } else {
            self.delta.remove(&key);
        }
    }

    /// Replaces the contents with a freshly built generation. Changes recorded
    /// while it was being built stay in the delta.
    pub fn publish(&mut self, writer: Writer, marks: [Mark; MARKS]) -> Result<(), String> {
        let name = self.format.name;
        let dir = writer.dir.clone();
        let path = writer.seal(&marks)?;
        swap_pointer(&dir, name, &path)?;
        let (base, marks) = self.format.open(&path)?;
        self.base = Some(base);
        self.marks = marks;
        // Unmapped now (or never mapped); a file still in use elsewhere is
        // retried at the next publish.
        for (_, old) in generations(&dir, name) {
            if old != path {
                let _ = std::fs::remove_file(old);
            }
        }
        Ok(())
    }

    /// Folds a large delta into a new generation.
    pub fn merge_if_large(&mut self) -> Result<(), String> {
        let count = self.base.as_ref().map_or(0, |b| b.count);
        if self.delta.len() <= MERGE_MIN.max(count / 20) {
            return Ok(());
        }
        self.merge()
    }

    pub fn merge(&mut self) -> Result<(), String> {
        let Some(dir) = self.dir.clone() else {
            return Ok(());
        };
        let mut writer = Writer::create(&dir, &self.format)?;
        if let Some(base) = &self.base {
            for record in base.words().chunks_exact(1 + self.format.words()) {
                if !self.delta.contains_key(&record[0]) {
                    writer.push(record[0], &record[1..])?;
                }
            }
        }
        for (key, signature) in &self.delta {
            if let Some(signature) = signature {
                writer.push(*key, signature)?;
            }
        }
        let marks = self.marks;
        self.publish(writer, marks)?;
        self.delta.clear();
        Ok(())
    }

    /// The `pool` nearest keys to each query by Hamming distance, skipping
    /// `skip`.
    pub fn scan(&self, queries: &[Vec<u64>], pool: usize, skip: &HashSet<u64>) -> Vec<Vec<u64>> {
        let changed = self.changed(skip);
        self.hamming(queries, pool, skip, &changed)
            .into_iter()
            .map(|found| found.into_iter().map(|at| self.record(at, &changed).0).collect())
            .collect()
    }

    /// The `pool` best keys to each probe: the `coarse` nearest by Hamming
    /// distance, re-scored from their signatures. With each key comes the
    /// cosine its signature suggests.
    pub fn search(
        &self,
        probes: &[Probe],
        coarse: usize,
        pool: usize,
        skip: &HashSet<u64>,
    ) -> Vec<Vec<(u64, f32)>> {
        let changed = self.changed(skip);
        let signatures: Vec<Vec<u64>> = probes.iter().map(|p| p.signature.clone()).collect();
        let found = self.hamming(&signatures, coarse.max(pool), skip, &changed);
        let rescore = |probe: &Probe, found: &[u32]| -> Vec<(u64, f32)> {
            let mut scored: Vec<(f32, u64)> = found
                .iter()
                .map(|&at| {
                    let (key, signature) = self.record(at, &changed);
                    (probe.score(signature), key)
                })
                .collect();
            let best = |a: &(f32, u64), b: &(f32, u64)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
            if scored.len() > pool && pool > 0 {
                scored.select_nth_unstable_by(pool - 1, best);
                scored.truncate(pool);
            }
            scored.sort_unstable_by(best);
            scored
                .into_iter()
                .map(|(score, key)| (key, probe.cosine(score)))
                .collect()
        };
        let share = probes.len().div_ceil(threads()).max(1);
        std::thread::scope(|scope| {
            let workers: Vec<_> = probes
                .chunks(share)
                .zip(found.chunks(share))
                .map(|(probes, found)| {
                    let rescore = &rescore;
                    scope.spawn(move || {
                        probes
                            .iter()
                            .zip(found)
                            .map(|(probe, found)| rescore(probe, found))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().expect("signature rescore thread"))
                .collect()
        })
    }

    /// The live delta entries, which stand in for their records in the file.
    fn changed(&self, skip: &HashSet<u64>) -> Vec<(u64, &[u64])> {
        let mut changed: Vec<(u64, &[u64])> = self
            .delta
            .iter()
            .filter(|(key, _)| !skip.contains(key))
            .filter_map(|(key, signature)| Some((*key, &**signature.as_ref()?)))
            .collect();
        changed.sort_unstable_by_key(|entry| entry.0);
        changed
    }

    fn base_words(&self) -> &[u64] {
        self.base.as_ref().map_or(&[][..], Base::words)
    }

    /// Record `at`: positions in the file first, then in `changed`.
    fn record<'a>(&'a self, at: u32, changed: &[(u64, &'a [u64])]) -> (u64, &'a [u64]) {
        let record = 1 + self.format.words();
        let records = self.base_words();
        let count = records.len() / record;
        let at = at as usize;
        if at < count {
            let start = at * record;
            (records[start], &records[start + 1..start + record])
        } else {
            changed[at - count]
        }
    }

    /// Positions of the `pool` nearest records to each query. One pass over the
    /// file, split across up to four threads.
    fn hamming(
        &self,
        queries: &[Vec<u64>],
        pool: usize,
        skip: &HashSet<u64>,
        changed: &[(u64, &[u64])],
    ) -> Vec<Vec<u32>> {
        if queries.is_empty() || pool == 0 {
            return vec![Vec::new(); queries.len()];
        }
        let words = self.format.words();
        let record = 1 + words;
        let records = self.base_words();
        let count = records.len() / record;
        let threads = if count < PARALLEL_MIN { 1 } else { threads() };
        let hidden = |key: u64| skip.contains(&key) || self.delta.contains_key(&key);
        let chunk = count.div_ceil(threads).max(1);
        let mut tops: Vec<Top> = queries.iter().map(|_| Top::new(pool)).collect();
        if threads == 1 {
            scan_records(records, 0, words, queries, &hidden, &mut tops);
        } else {
            let hidden = &hidden;
            std::thread::scope(|scope| {
                let workers: Vec<_> = records
                    .chunks(chunk * record)
                    .enumerate()
                    .map(|(part_number, part)| {
                        scope.spawn(move || {
                            let mut tops: Vec<Top> =
                                queries.iter().map(|_| Top::new(pool)).collect();
                            let first = (part_number * chunk) as u32;
                            scan_records(part, first, words, queries, hidden, &mut tops);
                            tops
                        })
                    })
                    .collect();
                for worker in workers {
                    let part = worker.join().expect("signature scan thread");
                    for (top, other) in tops.iter_mut().zip(part) {
                        for (distance, at) in other.items {
                            top.offer(distance, at);
                        }
                    }
                }
            });
        }
        for (i, (_, signature)) in changed.iter().enumerate() {
            for (query, top) in queries.iter().zip(tops.iter_mut()) {
                let distance = query
                    .iter()
                    .zip(signature.iter())
                    .map(|(a, b)| (a ^ b).count_ones())
                    .sum();
                top.offer(distance, (count + i) as u32);
            }
        }
        tops.into_iter().map(Top::into_positions).collect()
    }
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(SCAN_THREADS)
}

/// Bounded "smallest by (distance, position)" collector.
struct Top {
    pool: usize,
    limit: u32,
    items: Vec<(u32, u32)>,
}

impl Top {
    fn new(pool: usize) -> Self {
        Top {
            pool,
            limit: u32::MAX,
            items: Vec::new(),
        }
    }

    #[inline(always)]
    fn offer(&mut self, distance: u32, at: u32) {
        if distance <= self.limit {
            self.items.push((distance, at));
            if self.items.len() >= self.pool.saturating_mul(2) {
                self.shrink();
            }
        }
    }

    fn shrink(&mut self) {
        if self.items.len() > self.pool {
            self.items.select_nth_unstable(self.pool - 1);
            self.items.truncate(self.pool);
            self.limit = self.items[self.pool - 1].0;
        }
    }

    fn into_positions(mut self) -> Vec<u32> {
        self.shrink();
        self.items.sort_unstable();
        self.items.into_iter().map(|(_, at)| at).collect()
    }
}

#[inline(always)]
fn scan_width<const WORDS: usize>(
    records: &[u64],
    first: u32,
    queries: &[Vec<u64>],
    hidden: &impl Fn(u64) -> bool,
    tops: &mut [Top],
) {
    let queries: Vec<[u64; WORDS]> = queries
        .iter()
        .map(|q| q[..].try_into().expect("signature width"))
        .collect();
    for (record, at) in records.chunks_exact(1 + WORDS).zip(first..) {
        let signature: &[u64; WORDS] = record[1..].try_into().expect("record width");
        for (query, top) in queries.iter().zip(tops.iter_mut()) {
            let mut distance = 0;
            for i in 0..WORDS {
                distance += (query[i] ^ signature[i]).count_ones();
            }
            if distance <= top.limit && !hidden(record[0]) {
                top.offer(distance, at);
            }
        }
    }
}

#[inline(always)]
fn scan_any(
    records: &[u64],
    first: u32,
    words: usize,
    queries: &[Vec<u64>],
    hidden: &impl Fn(u64) -> bool,
    tops: &mut [Top],
) {
    match words {
        4 => scan_width::<4>(records, first, queries, hidden, tops),
        12 => scan_width::<12>(records, first, queries, hidden, tops),
        _ => unreachable!("unsupported signature width"),
    }
}

/// Four queries at a time: a record word is compared with that word of all four
/// in one register, and bits are counted by nibble lookup. The same offers, in
/// the same order per query, as `scan_width`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,popcnt")]
unsafe fn scan_avx2<const WORDS: usize>(
    records: &[u64],
    first: u32,
    queries: &[Vec<u64>],
    hidden: &impl Fn(u64) -> bool,
    tops: &mut [Top],
) {
    use std::arch::x86_64::*;
    // Byte counters hold up to 255, eight bits a word.
    const { assert!(WORDS * 8 <= 255) };
    let whole = queries.len() / 4 * 4;
    let (grouped, rest) = queries.split_at(whole);
    let (grouped_tops, rest_tops) = tops.split_at_mut(whole);
    let lanes: Vec<[__m256i; WORDS]> = grouped
        .chunks_exact(4)
        .map(|four| {
            std::array::from_fn(|i| {
                _mm256_set_epi64x(
                    four[3][i] as i64,
                    four[2][i] as i64,
                    four[1][i] as i64,
                    four[0][i] as i64,
                )
            })
        })
        .collect();
    let limits_of = |tops: &[Top]| {
        _mm256_set_epi64x(
            i64::from(tops[3].limit),
            i64::from(tops[2].limit),
            i64::from(tops[1].limit),
            i64::from(tops[0].limit),
        )
    };
    let mut limits: Vec<__m256i> = grouped_tops.chunks_exact(4).map(limits_of).collect();
    let counts = _mm256_setr_epi8(
        0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4, 0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3,
        3, 4,
    );
    let nibble = _mm256_set1_epi8(0x0f);
    let zero = _mm256_setzero_si256();
    let rest: Vec<[u64; WORDS]> = rest
        .iter()
        .map(|q| q[..].try_into().expect("signature width"))
        .collect();
    for (record, at) in records.chunks_exact(1 + WORDS).zip(first..) {
        let signature: &[u64; WORDS] = record[1..].try_into().expect("record width");
        let words: [__m256i; WORDS] =
            std::array::from_fn(|i| _mm256_set1_epi64x(signature[i] as i64));
        for (group, lane) in lanes.iter().enumerate() {
            let mut bytes = zero;
            for i in 0..WORDS {
                let differing = _mm256_xor_si256(words[i], lane[i]);
                let low = _mm256_and_si256(differing, nibble);
                let high = _mm256_and_si256(_mm256_srli_epi16::<4>(differing), nibble);
                bytes = _mm256_add_epi8(
                    bytes,
                    _mm256_add_epi8(
                        _mm256_shuffle_epi8(counts, low),
                        _mm256_shuffle_epi8(counts, high),
                    ),
                );
            }
            let sums = _mm256_sad_epu8(bytes, zero);
            let over = _mm256_cmpgt_epi64(sums, limits[group]);
            let mut within = !_mm256_movemask_pd(_mm256_castsi256_pd(over)) & 0xf;
            if within == 0 || hidden(record[0]) {
                continue;
            }
            let mut distances = [0u64; 4];
            _mm256_storeu_si256(distances.as_mut_ptr().cast(), sums);
            let four = &mut grouped_tops[group * 4..group * 4 + 4];
            while within != 0 {
                let lane = within.trailing_zeros() as usize;
                within &= within - 1;
                four[lane].offer(distances[lane] as u32, at);
            }
            limits[group] = limits_of(four);
        }
        for (query, top) in rest.iter().zip(rest_tops.iter_mut()) {
            let mut distance = 0;
            for i in 0..WORDS {
                distance += (query[i] ^ signature[i]).count_ones();
            }
            if distance <= top.limit && !hidden(record[0]) {
                top.offer(distance, at);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "popcnt")]
unsafe fn scan_popcnt(
    records: &[u64],
    first: u32,
    words: usize,
    queries: &[Vec<u64>],
    hidden: &impl Fn(u64) -> bool,
    tops: &mut [Top],
) {
    scan_any(records, first, words, queries, hidden, tops)
}

fn scan_records(
    records: &[u64],
    first: u32,
    words: usize,
    queries: &[Vec<u64>],
    hidden: &impl Fn(u64) -> bool,
    tops: &mut [Top],
) {
    #[cfg(target_arch = "x86_64")]
    if queries.len() >= 4
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("popcnt")
    {
        // SAFETY: the CPU features were just detected.
        return unsafe {
            match words {
                4 => scan_avx2::<4>(records, first, queries, hidden, tops),
                12 => scan_avx2::<12>(records, first, queries, hidden, tops),
                _ => unreachable!("unsupported signature width"),
            }
        };
    }
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("popcnt") {
        // SAFETY: the CPU feature was just detected.
        return unsafe { scan_popcnt(records, first, words, queries, hidden, tops) };
    }
    scan_any(records, first, words, queries, hidden, tops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(model: &str) -> Format {
        Format {
            name: "notes",
            bits: BLOCK_BITS,
            dims: 8,
            model: model.into(),
        }
    }

    fn sig(seed: u64) -> Vec<u64> {
        (0..12).map(|i| splitmix(seed * 12 + i)).collect()
    }

    fn built(dir: &Path, keys: std::ops::Range<u64>) -> Store {
        let (mut store, _) = Store::open(dir, format("m1"));
        let mut writer = Writer::create(dir, store.format()).unwrap();
        for key in keys {
            writer.push(key, &sig(key)).unwrap();
        }
        let marks = [Mark { since: 7, rowid: 9 }; MARKS];
        store.publish(writer, marks).unwrap();
        store
    }

    fn nearest(store: &Store, key: u64) -> u64 {
        store.scan(&[sig(key)], 1, &HashSet::new())[0][0]
    }

    fn current_file(dir: &Path) -> PathBuf {
        dir.join(std::fs::read_to_string(dir.join("notes.ptr")).unwrap())
    }

    #[test]
    fn round_trip_keeps_records_and_marks() {
        let dir = tempfile::tempdir().unwrap();
        built(dir.path(), 0..100);
        let (store, reason) = Store::open(dir.path(), format("m1"));
        assert_eq!(reason, None);
        assert_eq!(store.len(), 100);
        assert_eq!(store.marks[2], Mark { since: 7, rowid: 9 });
        assert_eq!(nearest(&store, 42), 42);
    }

    #[test]
    fn damaged_truncated_or_wrong_model_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        built(dir.path(), 0..10);
        assert!(Store::open(dir.path(), format("m2")).1.is_some());
        let file = current_file(dir.path());
        let good = std::fs::read(&file).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        std::fs::write(&file, &bad).unwrap();
        let (store, reason) = Store::open(dir.path(), format("m1"));
        assert_eq!(reason.as_deref(), Some("checksum mismatch"));
        assert_eq!(store.len(), 0);
        std::fs::write(&file, &good[..good.len() - 8]).unwrap();
        assert!(Store::open(dir.path(), format("m1")).1.is_some());
        std::fs::write(&file, b"x").unwrap();
        assert!(Store::open(dir.path(), format("m1")).1.is_some());
    }

    #[test]
    fn crash_before_the_pointer_swap_keeps_the_old_generation() {
        let dir = tempfile::tempdir().unwrap();
        built(dir.path(), 0..10);
        let mut writer = Writer::create(dir.path(), &format("m1")).unwrap();
        writer.push(99, &sig(99)).unwrap();
        // Sealed but never named by the pointer, as after a crash.
        writer.seal(&[Mark::default(); MARKS]).unwrap();
        let mut partial = Writer::create(dir.path(), &format("m1")).unwrap();
        partial.push(5, &sig(5)).unwrap();
        drop(partial);
        let (store, reason) = Store::open(dir.path(), format("m1"));
        assert_eq!(reason, None);
        assert_eq!(store.len(), 10);
        // The next publish still picks an unused generation and cleans up.
        let store = built(dir.path(), 0..3);
        assert_eq!(store.len(), 3);
        assert_eq!(generations(dir.path(), "notes").len(), 1);
    }

    #[test]
    fn an_abandoned_writer_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Writer::create(dir.path(), &format("m1")).unwrap();
        writer.push(1, &sig(1)).unwrap();
        drop(writer);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn opening_removes_only_old_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        built(dir.path(), 0..10);
        let live = current_file(dir.path());
        let leave = |name: &str, hours: u64| {
            let file = File::create(dir.path().join(name)).unwrap();
            let age = std::time::Duration::from_secs(hours * 3600);
            file.set_modified(std::time::SystemTime::now() - age).unwrap();
        };
        leave("notes.dead.tmp", 2);
        leave("notes.77.sig", 2);
        leave("notes.busy.tmp", 0);
        leave("notes.78.sig", 0);
        leave("blocks.other.tmp", 2);
        File::options()
            .write(true)
            .open(&live)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
            .unwrap();
        let (store, reason) = Store::open(dir.path(), format("m1"));
        assert_eq!((reason, store.len()), (None, 10));
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let live = live.file_name().unwrap().to_str().unwrap().to_string();
        let mut expected = vec![
            "blocks.other.tmp".to_string(),
            live,
            "notes.78.sig".into(),
            "notes.busy.tmp".into(),
            "notes.ptr".into(),
        ];
        expected.sort();
        assert_eq!(left, expected);
    }

    #[test]
    fn delta_overrides_the_file_and_merges_into_a_new_generation() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = built(dir.path(), 0..50);
        store.remove(7);
        store.set(8, sig(1_000));
        store.set(60, sig(60));
        assert_ne!(nearest(&store, 7), 7);
        assert_eq!(nearest(&store, 1_000), 8);
        assert_eq!(nearest(&store, 60), 60);
        store.merge().unwrap();
        let (reopened, _) = Store::open(dir.path(), format("m1"));
        assert_eq!(reopened.len(), 50);
        assert_eq!(nearest(&reopened, 1_000), 8);
        // Delete then re-add.
        store.remove(60);
        store.set(60, sig(61));
        assert_eq!(nearest(&store, 61), 60);
    }

    #[test]
    fn parallel_scan_matches_a_sorted_brute_force() {
        let dir = tempfile::tempdir().unwrap();
        let count = PARALLEL_MIN as u64 + 5_000;
        let store = built(dir.path(), 0..count);
        let query = sig(3);
        let skip = HashSet::from([3u64]);
        let mut all: Vec<(u32, u64)> = (0..count)
            .filter(|key| !skip.contains(key))
            .map(|key| {
                let distance = sig(key)
                    .iter()
                    .zip(&query)
                    .map(|(a, b)| (a ^ b).count_ones())
                    .sum();
                (distance, key)
            })
            .collect();
        all.sort_unstable();
        let expected: Vec<u64> = all.iter().take(64).map(|(_, key)| *key).collect();
        assert_eq!(store.scan(&[query], 64, &skip)[0], expected);
    }

    #[test]
    fn the_scan_used_here_matches_the_portable_one() {
        for words in [4usize, 12] {
            // Few distinct words, so distances tie and limits are hit exactly.
            let word = |seed: u64| splitmix(seed % 977);
            let records: Vec<u64> = (0..20_000u64)
                .flat_map(|key| {
                    std::iter::once(key)
                        .chain((0..words as u64).map(move |i| word(key * words as u64 + i)))
                })
                .collect();
            for count in [1usize, 4, 7, 24] {
                let queries: Vec<Vec<u64>> = (0..count as u64)
                    .map(|q| (0..words as u64).map(|i| word(q * 31 + i)).collect())
                    .collect();
                let hidden = |key: u64| key % 7 == 0;
                let tops = || -> Vec<Top> { queries.iter().map(|_| Top::new(50)).collect() };
                let (mut used, mut portable) = (tops(), tops());
                scan_records(&records, 3, words, &queries, &hidden, &mut used);
                scan_any(&records, 3, words, &queries, &hidden, &mut portable);
                let positions = |tops: Vec<Top>| -> Vec<Vec<u32>> {
                    tops.into_iter().map(Top::into_positions).collect()
                };
                assert_eq!(positions(used), positions(portable), "{words} words, {count}");
            }
        }
    }

    #[test]
    fn search_rescores_the_coarse_pool_from_file_and_delta() {
        let dir = tempfile::tempdir().unwrap();
        let vector = |seed: u64| -> Vec<f32> {
            (0..768)
                .map(|i| (splitmix(seed << 20 | i) % 2001) as f32 / 1000.0 - 1.0)
                .collect()
        };
        let format = Format {
            dims: 768,
            ..format("m1")
        };
        let (mut store, _) = Store::open(dir.path(), format.clone());
        let mut writer = Writer::create(dir.path(), &format).unwrap();
        for key in 0..300 {
            writer
                .push(key, &signature(&vector(key), BLOCK_BITS))
                .unwrap();
        }
        store.publish(writer, [Mark::default(); MARKS]).unwrap();
        store.set(1_000, signature(&vector(42), BLOCK_BITS));
        store.remove(42);
        // Halfway between two documents: both must survive the second score.
        let query: Vec<f32> = vector(42).iter().zip(vector(7)).map(|(a, b)| a + b).collect();
        let probes = [Probe::new(&query, BLOCK_BITS)];
        let found = store.search(&probes, 100, 2, &HashSet::new()).remove(0);
        let mut best: Vec<u64> = found.iter().map(|hit| hit.0).collect();
        best.sort_unstable();
        assert_eq!(best, [7, 1_000]);
        // Both sit at 45 degrees from the query.
        for (_, estimate) in found {
            assert!((estimate - 0.7).abs() < 0.12, "estimate {estimate}");
        }
        let skip = HashSet::from([1_000]);
        assert_eq!(store.search(&probes, 100, 1, &skip)[0][0].0, 7);
    }

    #[test]
    fn signature_tracks_angle() {
        let a: Vec<f32> = (0..768).map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0).collect();
        let near: Vec<f32> = a.iter().enumerate().map(|(i, v)| v + (i % 7) as f32 * 0.02).collect();
        let far: Vec<f32> = a.iter().rev().copied().collect();
        let distance = |x: &[f32], y: &[f32]| -> u32 {
            signature(x, NOTE_BITS)
                .iter()
                .zip(signature(y, NOTE_BITS))
                .map(|(a, b)| (a ^ b).count_ones())
                .sum()
        };
        assert_eq!(distance(&a, &a), 0);
        assert!(distance(&a, &near) < distance(&a, &far));
    }
}
