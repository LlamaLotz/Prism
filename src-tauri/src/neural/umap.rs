//! Pure-Rust deterministic 3D UMAP projection engine for EmbeddingGemma Matryoshka vectors.
//!
//! All parallel loops execute inside a caller-supplied capped Rayon pool
//! (`(physical_cores() / 2).clamp(1, 4)`), never on Rayon's unbounded global pool.

use rayon::prelude::*;
use std::collections::HashSet;

use super::binary::fnv1a_32;

pub const DEFAULT_MATRYOSHKA_DIM: usize = 256;
pub const SMALL_VAULT_THRESHOLD: usize = 16;
pub const K_NEIGHBORS: usize = 15;
pub const EXACT_KNN_THRESHOLD: usize = 4_000;
pub const UMAP_MIN_DIST: f32 = 0.12;
pub const UMAP_SPREAD: f32 = 1.0;
pub const UMAP_EPOCHS: usize = 250;
pub const NEG_SAMPLE_RATE: usize = 5;
pub const BLOCK_SATELLITE_RADIUS: f32 = 0.06;

const NN_DESCENT_MAX_ITERS: usize = 12;
const NN_DESCENT_DELTA_STOP: f64 = 0.001;
const SMOOTH_K_ITERS: usize = 64;
const SMALL_SPRING_ITERS: usize = 40;
const BASE_SEED: u64 = 0x5EED_9E0A_1B00_C10D;

/// Deterministic SplitMix64 PRNG.
#[derive(Clone, Debug)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0, 1)`.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u64 << 24) as f32))
    }

    /// Uniform integer in `0..bound` (`bound > 0`).
    #[inline]
    pub fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

/// Validates and defaults the requested Matryoshka dimension (`128` or `256`).
pub fn validate_matryoshka_dim(dim: Option<u32>) -> Result<usize, String> {
    match dim {
        None => Ok(DEFAULT_MATRYOSHKA_DIM),
        Some(128) => Ok(128),
        Some(256) => Ok(256),
        Some(_) => Err("INVALID_INPUT: matryoshkaDim must be 128 or 256".into()),
    }
}

/// Builds a dedicated capped Rayon pool (`(physical_cores() / 2).clamp(1, 4)`).
pub fn build_thread_pool() -> Result<rayon::ThreadPool, String> {
    let threads = (crate::structure::gemma::physical_cores() / 2).clamp(1, 4);
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("neural-umap-{i}"))
        .build()
        .map_err(|e| format!("STORAGE_ERROR: failed to build neural thread pool: {e}"))
}

/// Slices the first `dim` little-endian `f32` values from `blob` and L2-normalizes them.
pub fn slice_and_normalize_f32(blob: &[u8], dim: usize) -> Option<Vec<f32>> {
    let needed = dim.checked_mul(4)?;
    if blob.len() < needed {
        return None;
    }
    let mut vec = Vec::with_capacity(dim);
    let mut norm_sq = 0.0f32;
    for chunk in blob[..needed].chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !v.is_finite() {
            return None;
        }
        norm_sq += v * v;
        vec.push(v);
    }
    let norm = norm_sq.sqrt();
    if norm <= 1e-12 || !norm.is_finite() {
        return None;
    }
    let inv = 1.0 / norm;
    for v in &mut vec {
        *v *= inv;
    }
    Some(vec)
}

/// Dequantizes the first `dim` signed `i8` bytes using `scale` and L2-normalizes them.
pub fn slice_and_normalize_i8(blob: &[u8], scale: f32, dim: usize) -> Option<Vec<f32>> {
    if blob.len() < dim || !scale.is_finite() {
        return None;
    }
    let mut vec = Vec::with_capacity(dim);
    let mut norm_sq = 0.0f32;
    for &b in &blob[..dim] {
        let v = (b as i8 as f32) * scale;
        norm_sq += v * v;
        vec.push(v);
    }
    let norm = norm_sq.sqrt();
    if norm <= 1e-12 || !norm.is_finite() {
        return None;
    }
    let inv = 1.0 / norm;
    for v in &mut vec {
        *v *= inv;
    }
    Some(vec)
}

/// 8-lane unrolled dot product for unit vectors.
#[inline]
pub fn dot8(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut s4 = 0.0f32;
    let mut s5 = 0.0f32;
    let mut s6 = 0.0f32;
    let mut s7 = 0.0f32;
    let mut i = 0;
    let chunks = n / 8 * 8;
    while i < chunks {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        s4 += a[i + 4] * b[i + 4];
        s5 += a[i + 5] * b[i + 5];
        s6 += a[i + 6] * b[i + 6];
        s7 += a[i + 7] * b[i + 7];
        i += 8;
    }
    let mut total = (s0 + s1) + (s2 + s3) + (s4 + s5) + (s6 + s7);
    while i < n {
        total += a[i] * b[i];
        i += 1;
    }
    total
}

#[inline]
pub fn cosine_dist(a: &[f32], b: &[f32]) -> f32 {
    (1.0 - dot8(a, b)).clamp(0.0, 2.0)
}

pub struct ProjectionOutput {
    pub coords: Vec<[f32; 3]>,
    pub layout_kind: &'static str,
    pub knn: Vec<Vec<(usize, f32)>>,
}

/// Projects L2-normalized `dim`-d note vectors into `[-1, 1]^3`.
pub fn project_notes(
    vectors: &[Vec<f32>],
    dim: usize,
    pool: &rayon::ThreadPool,
    mut on_progress: impl FnMut(f32),
) -> ProjectionOutput {
    let n = vectors.len();
    if n == 0 {
        return ProjectionOutput {
            coords: Vec::new(),
            layout_kind: "none",
            knn: Vec::new(),
        };
    }

    on_progress(0.10);
    if n < SMALL_VAULT_THRESHOLD {
        let knn = if n > 1 {
            pool.install(|| exact_knn(vectors, (n - 1).min(K_NEIGHBORS)))
        } else {
            vec![Vec::new()]
        };
        on_progress(0.50);
        let coords = geometric_fallback(vectors);
        on_progress(0.85);
        return ProjectionOutput {
            coords,
            layout_kind: "geometric_fallback",
            knn,
        };
    }

    let k = K_NEIGHBORS.min(n - 1);
    let knn = pool.install(|| {
        if n <= EXACT_KNN_THRESHOLD {
            exact_knn(vectors, k)
        } else {
            nn_descent_knn(vectors, k, dim)
        }
    });
    on_progress(0.45);

    let (edges, weights) = build_fuzzy_simplicial_set(&knn, k);
    on_progress(0.55);

    let mut coords = pca_init_3d(vectors, dim, pool);
    on_progress(0.60);

    let (a, b) = fit_umap_ab(UMAP_MIN_DIST, UMAP_SPREAD);
    run_umap_sgd(&mut coords, &edges, &weights, a, b, UMAP_EPOCHS, &mut |frac| {
        on_progress(0.60 + 0.25 * frac);
    });

    normalize_coords(&mut coords);
    on_progress(0.85);

    ProjectionOutput {
        coords,
        layout_kind: "umap",
        knn,
    }
}

/// Deterministic golden-angle Fibonacci sphere + short pairwise cosine spring relaxation.
fn geometric_fallback(vectors: &[Vec<f32>]) -> Vec<[f32; 3]> {
    let n = vectors.len();
    if n == 1 {
        return vec![[0.0, 0.0, 0.0]];
    }
    let golden_angle = std::f32::consts::PI * (3.0 - 5.0_f32.sqrt());
    let mut coords: Vec<[f32; 3]> = (0..n)
        .map(|i| {
            let y = 1.0 - (i as f32 / (n - 1).max(1) as f32) * 2.0;
            let radius = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden_angle * i as f32;
            [theta.cos() * radius, y, theta.sin() * radius]
        })
        .collect();

    // Short pairwise cosine spring relaxation.
    let step = 0.08_f32;
    let mut forces = vec![[0.0f32; 3]; n];
    for _ in 0..SMALL_SPRING_ITERS {
        for f in &mut forces {
            *f = [0.0; 3];
        }
        for i in 0..n {
            for j in (i + 1)..n {
                let target = (cosine_dist(&vectors[i], &vectors[j]) * 1.1).clamp(0.18, 1.8);
                let dx = coords[j][0] - coords[i][0];
                let dy = coords[j][1] - coords[i][1];
                let dz = coords[j][2] - coords[i][2];
                let dist = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-4);
                let f = (dist - target) * 0.5 / (n as f32);
                let fx = f * dx / dist;
                let fy = f * dy / dist;
                let fz = f * dz / dist;
                forces[i][0] += fx;
                forces[i][1] += fy;
                forces[i][2] += fz;
                forces[j][0] -= fx;
                forces[j][1] -= fy;
                forces[j][2] -= fz;
            }
        }
        for i in 0..n {
            coords[i][0] += forces[i][0] * step;
            coords[i][1] += forces[i][1] * step;
            coords[i][2] += forces[i][2] * step;
        }
    }

    normalize_coords(&mut coords);
    coords
}

/// Exact parallel top-`k` cosine neighbors for `N <= 4,000`.
fn exact_knn(vectors: &[Vec<f32>], k: usize) -> Vec<Vec<(usize, f32)>> {
    let n = vectors.len();
    (0..n)
        .into_par_iter()
        .map(|i| {
            let vi = &vectors[i];
            let mut heap: Vec<(usize, f32)> = Vec::with_capacity(k + 1);
            for (j, vj) in vectors.iter().enumerate() {
                if i == j {
                    continue;
                }
                let d = cosine_dist(vi, vj);
                if heap.len() < k {
                    heap.push((j, d));
                    if heap.len() == k {
                        heap.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                    }
                } else if d < heap[k - 1].1 || (d == heap[k - 1].1 && j < heap[k - 1].0) {
                    heap[k - 1] = (j, d);
                    let mut idx = k - 1;
                    while idx > 0
                        && (heap[idx].1 < heap[idx - 1].1
                            || (heap[idx].1 == heap[idx - 1].1 && heap[idx].0 < heap[idx - 1].0))
                    {
                        heap.swap(idx, idx - 1);
                        idx -= 1;
                    }
                }
            }
            if heap.len() < k {
                heap.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            }
            heap
        })
        .collect()
}

/// Deterministic RP-tree partition to seed NN-Descent.
fn build_rp_leaf_groups(
    vectors: &[Vec<f32>],
    indices: Vec<usize>,
    dim: usize,
    leaf_size: usize,
    rng: &mut SplitMix64,
    out: &mut Vec<Vec<usize>>,
) {
    if indices.len() <= leaf_size {
        out.push(indices);
        return;
    }
    let a = indices[rng.next_usize(indices.len())];
    let mut b = indices[rng.next_usize(indices.len())];
    if a == b {
        b = indices[(indices.iter().position(|&x| x == a).unwrap_or(0) + 1) % indices.len()];
    }
    let mut plane = vec![0.0f32; dim];
    let mut mid = 0.0f32;
    for d in 0..dim {
        let diff = vectors[a][d] - vectors[b][d];
        plane[d] = diff;
        mid += diff * 0.5 * (vectors[a][d] + vectors[b][d]);
    }

    let mut left = Vec::with_capacity(indices.len() / 2 + 1);
    let mut right = Vec::with_capacity(indices.len() / 2 + 1);
    for &idx in &indices {
        if dot8(&vectors[idx], &plane) >= mid {
            left.push(idx);
        } else {
            right.push(idx);
        }
    }
    if left.is_empty() || right.is_empty() {
        let split = indices.len() / 2;
        out.push(indices[..split].to_vec());
        out.push(indices[split..].to_vec());
        return;
    }
    build_rp_leaf_groups(vectors, left, dim, leaf_size, rng, out);
    build_rp_leaf_groups(vectors, right, dim, leaf_size, rng, out);
}

#[inline]
fn insert_neighbor(list: &mut Vec<(usize, f32)>, k: usize, j: usize, d: f32) -> bool {
    if list.iter().any(|&(id, _)| id == j) {
        return false;
    }
    if list.len() < k {
        list.push((j, d));
        let mut idx = list.len() - 1;
        while idx > 0
            && (list[idx].1 < list[idx - 1].1
                || (list[idx].1 == list[idx - 1].1 && list[idx].0 < list[idx - 1].0))
        {
            list.swap(idx, idx - 1);
            idx -= 1;
        }
        return true;
    }
    if d < list[k - 1].1 || (d == list[k - 1].1 && j < list[k - 1].0) {
        list[k - 1] = (j, d);
        let mut idx = k - 1;
        while idx > 0
            && (list[idx].1 < list[idx - 1].1
                || (list[idx].1 == list[idx - 1].1 && list[idx].0 < list[idx - 1].0))
        {
            list.swap(idx, idx - 1);
            idx -= 1;
        }
        return true;
    }
    false
}

/// Parallel NN-Descent with deterministic RP-tree initialization for `N > 4,000`.
fn nn_descent_knn(vectors: &[Vec<f32>], k: usize, dim: usize) -> Vec<Vec<(usize, f32)>> {
    let n = vectors.len();
    let mut rng = SplitMix64::new(BASE_SEED ^ (n as u64));
    let mut graph: Vec<Vec<(usize, f32)>> = (0..n).map(|_| Vec::with_capacity(k)).collect();

    // Build 3 deterministic RP-trees to seed high-recall initial neighborhoods.
    let leaf_size = (k * 2).max(24);
    let all_indices: Vec<usize> = (0..n).collect();
    for _tree in 0..3 {
        let mut leaves = Vec::new();
        build_rp_leaf_groups(vectors, all_indices.clone(), dim, leaf_size, &mut rng, &mut leaves);
        for leaf in leaves {
            for &i in &leaf {
                for &j in &leaf {
                    if i == j {
                        continue;
                    }
                    let d = cosine_dist(&vectors[i], &vectors[j]);
                    insert_neighbor(&mut graph[i], k, j, d);
                }
            }
        }
    }

    // Ensure every node starts with a full neighbor list.
    for i in 0..n {
        let mut tries = 0;
        while graph[i].len() < k && tries < k * 4 {
            tries += 1;
            let j = rng.next_usize(n);
            if i == j {
                continue;
            }
            let d = cosine_dist(&vectors[i], &vectors[j]);
            insert_neighbor(&mut graph[i], k, j, d);
        }
    }

    let threshold = (NN_DESCENT_DELTA_STOP * (n * k) as f64).ceil() as usize;
    let max_cand = (k * 2).min(32);

    for _iter in 0..NN_DESCENT_MAX_ITERS {
        // Build symmetrized neighbor adjacency lists for local join.
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, nbrs) in graph.iter().enumerate() {
            for &(j, _) in nbrs {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
        // Compute candidate updates per node in parallel.
        let updates: Vec<(usize, Vec<(usize, f32)>)> = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut seen: HashSet<usize> = graph[i].iter().map(|&(j, _)| j).collect();
                seen.insert(i);
                let worst = graph[i].last().map(|&(_, d)| d).unwrap_or(2.0);
                let mut found: Vec<(usize, f32)> = Vec::new();
                let nbrs_i = &adj[i];
                let limit_i = nbrs_i.len().min(max_cand);
                for &u in &nbrs_i[..limit_i] {
                    let nbrs_u = &graph[u];
                    for &(v, _) in nbrs_u {
                        if seen.insert(v) {
                            let d = cosine_dist(&vectors[i], &vectors[v]);
                            if d < worst || graph[i].len() < k {
                                found.push((v, d));
                            }
                        }
                    }
                }
                (i, found)
            })
            .collect();

        let mut changes = 0usize;
        for (i, found) in updates {
            for (j, d) in found {
                if insert_neighbor(&mut graph[i], k, j, d) {
                    changes += 1;
                }
            }
        }
        if changes <= threshold {
            break;
        }
    }

    graph
}

/// Smooth local scale (`sigma_i`) via 64-iteration binary search and symmetrized fuzzy union.
fn build_fuzzy_simplicial_set(
    knn: &[Vec<(usize, f32)>],
    k: usize,
) -> (Vec<(usize, usize)>, Vec<f32>) {
    let n = knn.len();
    let target = (k as f64).log2();
    let mut directed = std::collections::HashMap::<(usize, usize), f64>::with_capacity(n * k);

    for (i, nbrs) in knn.iter().enumerate() {
        if nbrs.is_empty() {
            continue;
        }
        let rho = nbrs
            .iter()
            .map(|&(_, d)| d as f64)
            .find(|&d| d > 0.0)
            .unwrap_or(0.0);

        let mut lo = 0.0_f64;
        let mut hi = f64::INFINITY;
        let mut mid = 1.0_f64;
        for _ in 0..SMOOTH_K_ITERS {
            let mut sum = 0.0_f64;
            for &(_, d) in nbrs {
                let shifted = d as f64 - rho;
                if shifted <= 0.0 {
                    sum += 1.0;
                } else {
                    sum += (-shifted / mid).exp();
                }
            }
            if (sum - target).abs() < 1e-5 {
                break;
            }
            if sum > target {
                hi = mid;
                mid = (lo + hi) * 0.5;
            } else {
                lo = mid;
                if hi.is_infinite() {
                    mid *= 2.0;
                } else {
                    mid = (lo + hi) * 0.5;
                }
            }
        }
        let sigma = mid.max(1e-8);
        for &(j, d) in nbrs {
            let shifted = d as f64 - rho;
            let p = if shifted <= 0.0 {
                1.0
            } else {
                (-shifted / sigma).exp()
            };
            directed.insert((i, j), p);
        }
    }

    // Symmetrized fuzzy union: w_ij = p_i|j + p_j|i - p_i|j * p_j|i.
    let mut sym = std::collections::HashMap::<(usize, usize), f64>::with_capacity(directed.len());
    for (&(i, j), &p_ij) in &directed {
        let key = if i < j { (i, j) } else { (j, i) };
        if sym.contains_key(&key) {
            continue;
        }
        let p_ji = directed.get(&(j, i)).copied().unwrap_or(0.0);
        let w = p_ij + p_ji - p_ij * p_ji;
        if w > 1e-4 {
            sym.insert(key, w);
        }
    }

    let mut pairs: Vec<((usize, usize), f64)> = sym.into_iter().collect();
    pairs.sort_unstable_by_key(|&(k, _)| k);
    let edges = pairs.iter().map(|&(e, _)| e).collect();
    let weights = pairs.iter().map(|&(_, w)| w as f32).collect();
    (edges, weights)
}

/// Deterministic 3D PCA initialization using 3 orthogonalized power iterations.
fn pca_init_3d(vectors: &[Vec<f32>], dim: usize, pool: &rayon::ThreadPool) -> Vec<[f32; 3]> {
    let n = vectors.len();
    let mut mean = vec![0.0f32; dim];
    for v in vectors {
        for d in 0..dim {
            mean[d] += v[d];
        }
    }
    let inv_n = 1.0 / (n as f32);
    for m in &mut mean {
        *m *= inv_n;
    }

    let mut rng = SplitMix64::new(BASE_SEED ^ 0xA1B2_C3D4);
    let mut basis: Vec<Vec<f32>> = Vec::with_capacity(3);

    for _comp in 0..3 {
        let mut w: Vec<f32> = (0..dim).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
        orthogonalize_and_normalize(&mut w, &basis);
        for _iter in 0..16 {
            let w_ref = &w;
            let mean_ref = &mean;
            let next: Vec<f32> = pool.install(|| {
                vectors
                    .par_iter()
                    .fold(
                        || vec![0.0f32; dim],
                        |mut acc, v| {
                            let mut proj = 0.0f32;
                            for d in 0..dim {
                                proj += (v[d] - mean_ref[d]) * w_ref[d];
                            }
                            for d in 0..dim {
                                acc[d] += (v[d] - mean_ref[d]) * proj;
                            }
                            acc
                        },
                    )
                    .reduce(
                        || vec![0.0f32; dim],
                        |mut a, b| {
                            for d in 0..dim {
                                a[d] += b[d];
                            }
                            a
                        },
                    )
            });
            w = next;
            orthogonalize_and_normalize(&mut w, &basis);
        }
        basis.push(w);
    }

    let mut coords: Vec<[f32; 3]> = vectors
        .iter()
        .map(|v| {
            let mut p = [0.0f32; 3];
            for c in 0..3 {
                let mut s = 0.0f32;
                for d in 0..dim {
                    s += (v[d] - mean[d]) * basis[c][d];
                }
                p[c] = s;
            }
            p
        })
        .collect();

    // Scale initial embedding to std ~ 1.0 per axis (stable for UMAP SGD).
    let mut max_abs = 0.0f32;
    for p in &coords {
        max_abs = max_abs.max(p[0].abs()).max(p[1].abs()).max(p[2].abs());
    }
    if max_abs > 1e-6 {
        let scale = 3.0 / max_abs;
        for p in &mut coords {
            p[0] *= scale;
            p[1] *= scale;
            p[2] *= scale;
        }
    }
    coords
}

fn orthogonalize_and_normalize(v: &mut [f32], basis: &[Vec<f32>]) {
    for b in basis {
        let proj = dot8(v, b);
        for d in 0..v.len() {
            v[d] -= proj * b[d];
        }
    }
    let norm = dot8(v, v).sqrt();
    if norm > 1e-12 {
        let inv = 1.0 / norm;
        for x in v.iter_mut() {
            *x *= inv;
        }
    } else if !v.is_empty() {
        v[0] = 1.0;
    }
}

/// Fits UMAP curve parameters `(a, b)` for `1 / (1 + a * d^(2b))` matching `min_dist` & `spread`.
fn fit_umap_ab(min_dist: f32, spread: f32) -> (f32, f32) {
    let md = min_dist as f64;
    let sp = spread as f64;
    let xs: Vec<f64> = (0..120).map(|i| (i as f64) * (sp * 3.0) / 119.0).collect();
    let ys: Vec<f64> = xs
        .iter()
        .map(|&x| if x <= md { 1.0 } else { (-(x - md) / sp).exp() })
        .collect();

    let loss = |a: f64, b: f64| -> f64 {
        xs.iter()
            .zip(ys.iter())
            .map(|(&x, &y)| {
                let pred = 1.0 / (1.0 + a * x.powf(2.0 * b));
                let e = pred - y;
                e * e
            })
            .sum()
    };

    let mut best_a = 1.5;
    let mut best_b = 0.9;
    let mut best_loss = loss(best_a, best_b);

    // Coarse grid search.
    for ai in 1..=30 {
        let a = ai as f64 * 0.25;
        for bi in 1..=20 {
            let b = 0.3 + bi as f64 * 0.08;
            let l = loss(a, b);
            if l < best_loss {
                best_loss = l;
                best_a = a;
                best_b = b;
            }
        }
    }

    // Fine coordinate refinement.
    let mut step_a = 0.15;
    let mut step_b = 0.05;
    for _ in 0..24 {
        for &da in &[-step_a, step_a] {
            let ca = (best_a + da).max(0.05);
            let l = loss(ca, best_b);
            if l < best_loss {
                best_loss = l;
                best_a = ca;
            }
        }
        for &db in &[-step_b, step_b] {
            let cb = (best_b + db).max(0.1);
            let l = loss(best_a, cb);
            if l < best_loss {
                best_loss = l;
                best_b = cb;
            }
        }
        step_a *= 0.78;
        step_b *= 0.78;
    }

    (best_a as f32, best_b as f32)
}

#[inline]
fn clip_grad(v: f32) -> f32 {
    v.clamp(-4.0, 4.0)
}

/// Deterministic UMAP SGD: attractive edges + 5x negative sampling.
fn run_umap_sgd(
    coords: &mut [[f32; 3]],
    edges: &[(usize, usize)],
    weights: &[f32],
    a: f32,
    b: f32,
    epochs: usize,
    on_progress: &mut impl FnMut(f32),
) {
    let n = coords.len();
    let m = edges.len();
    if n < 2 || m == 0 {
        return;
    }

    let max_w = weights.iter().copied().fold(0.0f32, f32::max).max(1e-6);
    let epochs_per_sample: Vec<f32> = weights
        .iter()
        .map(|&w| {
            let n_samples = (epochs as f32) * (w / max_w);
            if n_samples > 0.0 {
                (epochs as f32) / n_samples
            } else {
                f32::INFINITY
            }
        })
        .collect();
    let mut epoch_of_next_sample = epochs_per_sample.clone();
    let mut rng = SplitMix64::new(BASE_SEED ^ 0xD1B5_4A32_D192_ED03);

    for epoch in 0..epochs {
        let alpha = 1.0 - (epoch as f32) / (epochs as f32);
        let ef = epoch as f32;
        for edge_idx in 0..m {
            if epoch_of_next_sample[edge_idx] > ef {
                continue;
            }
            let (i, j) = edges[edge_idx];
            let ci = coords[i];
            let cj = coords[j];
            let dx = ci[0] - cj[0];
            let dy = ci[1] - cj[1];
            let dz = ci[2] - cj[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;

            if dist_sq > 0.0 {
                let grad_coeff = (-2.0 * a * b * dist_sq.powf(b - 1.0))
                    / (1.0 + a * dist_sq.powf(b));
                let gx = clip_grad(grad_coeff * dx) * alpha;
                let gy = clip_grad(grad_coeff * dy) * alpha;
                let gz = clip_grad(grad_coeff * dz) * alpha;
                coords[i][0] += gx;
                coords[i][1] += gy;
                coords[i][2] += gz;
                coords[j][0] -= gx;
                coords[j][1] -= gy;
                coords[j][2] -= gz;
            }

            // Negative sampling.
            for _ in 0..NEG_SAMPLE_RATE {
                let neg = rng.next_usize(n);
                if neg == i {
                    continue;
                }
                let ck = coords[neg];
                let ndx = coords[i][0] - ck[0];
                let ndy = coords[i][1] - ck[1];
                let ndz = coords[i][2] - ck[2];
                let ndist_sq = ndx * ndx + ndy * ndy + ndz * ndz;
                let rep_coeff = (2.0 * b) / ((0.001 + ndist_sq) * (1.0 + a * ndist_sq.powf(b)));
                let rx = if ndist_sq > 0.0 {
                    clip_grad(rep_coeff * ndx) * alpha
                } else {
                    (rng.next_f32() * 2.0 - 1.0) * 0.01 * alpha
                };
                let ry = if ndist_sq > 0.0 {
                    clip_grad(rep_coeff * ndy) * alpha
                } else {
                    (rng.next_f32() * 2.0 - 1.0) * 0.01 * alpha
                };
                let rz = if ndist_sq > 0.0 {
                    clip_grad(rep_coeff * ndz) * alpha
                } else {
                    (rng.next_f32() * 2.0 - 1.0) * 0.01 * alpha
                };
                coords[i][0] += rx;
                coords[i][1] += ry;
                coords[i][2] += rz;
            }

            epoch_of_next_sample[edge_idx] += epochs_per_sample[edge_idx];
        }
        if epoch % 25 == 0 {
            on_progress((epoch + 1) as f32 / epochs as f32);
        }
    }
}

/// Median-centers coordinates and scales by the 98th-percentile radius, softly clamped to `[-1, 1]^3`.
pub fn normalize_coords(coords: &mut [[f32; 3]]) {
    if coords.is_empty() {
        return;
    }
    for p in coords.iter_mut() {
        for axis in p.iter_mut() {
            if !axis.is_finite() {
                *axis = 0.0;
            }
        }
    }
    let mut medians = [0.0f32; 3];
    let mut buf = Vec::with_capacity(coords.len());
    for axis in 0..3 {
        buf.clear();
        for p in coords.iter() {
            buf.push(p[axis]);
        }
        buf.sort_by(|a, b| a.total_cmp(b));
        let mid = buf.len() / 2;
        medians[axis] = if buf.len() % 2 == 0 {
            0.5 * (buf[mid - 1] + buf[mid])
        } else {
            buf[mid]
        };
    }

    let mut radii = Vec::with_capacity(coords.len());
    for p in coords.iter_mut() {
        p[0] -= medians[0];
        p[1] -= medians[1];
        p[2] -= medians[2];
        radii.push((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt());
    }
    radii.sort_by(|a, b| a.total_cmp(b));
    let p98_idx = ((radii.len() - 1) as f32 * 0.98).round() as usize;
    let scale_radius = radii[p98_idx].max(1e-5);
    let inv = 0.95 / scale_radius;

    for p in coords.iter_mut() {
        for axis in p.iter_mut() {
            let scaled = *axis * inv;
            *axis = if !scaled.is_finite() {
                0.0
            } else {
                scaled.clamp(-1.0, 1.0)
            };
        }
    }
}

/// Projects block chunk vectors into local satellite offsets `(dx, dy, dz)` relative to parent note,
/// clamped to `BLOCK_SATELLITE_RADIUS` (`0.06`).
pub fn project_blocks(
    note_coords: &[[f32; 3]],
    note_vectors: &[Vec<f32>],
    knn: &[Vec<(usize, f32)>],
    blocks: &[(usize, String, Vec<f32>)],
) -> Vec<[f32; 3]> {
    let golden_angle = std::f32::consts::PI * (3.0 - 5.0_f32.sqrt());
    blocks
        .iter()
        .map(|(parent_idx, block_uid, bvec)| {
            let mut pull = [0.0f32; 3];
            if let (Some(p_coord), Some(nbrs)) = (note_coords.get(*parent_idx), knn.get(*parent_idx))
            {
                if !nbrs.is_empty() {
                    let mut scores = Vec::with_capacity(nbrs.len());
                    let mut max_score = f32::NEG_INFINITY;
                    for &(nbr_idx, _) in nbrs {
                        let sim = note_vectors
                            .get(nbr_idx)
                            .map(|nv| dot8(bvec, nv))
                            .unwrap_or(0.0);
                        let logit = sim * 5.0;
                        if logit > max_score {
                            max_score = logit;
                        }
                        scores.push((nbr_idx, logit));
                    }
                    let mut sum_exp = 0.0f32;
                    for (_, logit) in &mut scores {
                        let e = (*logit - max_score).exp();
                        *logit = e;
                        sum_exp += e;
                    }
                    if sum_exp > 1e-8 {
                        for (nbr_idx, w) in scores {
                            if let Some(nc) = note_coords.get(nbr_idx) {
                                let dx = nc[0] - p_coord[0];
                                let dy = nc[1] - p_coord[1];
                                let dz = nc[2] - p_coord[2];
                                let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-5);
                                let wn = w / sum_exp;
                                pull[0] += (dx / len) * wn;
                                pull[1] += (dy / len) * wn;
                                pull[2] += (dz / len) * wn;
                            }
                        }
                    }
                }
            }

            // Deterministic Fibonacci jitter keyed by block_uid hash.
            let h = fnv1a_32(block_uid);
            let y = 1.0 - 2.0 * ((h & 0xFFFF) as f32 / 65535.0);
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden_angle * ((h >> 16) as f32);
            let jitter = [theta.cos() * r * 0.018, y * 0.018, theta.sin() * r * 0.018];

            let mut off = [
                pull[0] * (BLOCK_SATELLITE_RADIUS * 0.65) + jitter[0],
                pull[1] * (BLOCK_SATELLITE_RADIUS * 0.65) + jitter[1],
                pull[2] * (BLOCK_SATELLITE_RADIUS * 0.65) + jitter[2],
            ];
            let norm = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
            if norm > BLOCK_SATELLITE_RADIUS {
                let s = BLOCK_SATELLITE_RADIUS / norm;
                off[0] *= s;
                off[1] *= s;
                off[2] *= s;
            }
            for v in &mut off {
                if !v.is_finite() {
                    *v = 0.0;
                }
            }
            off
        })
        .collect()
}
