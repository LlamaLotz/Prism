//! Deterministic, tiered concurrency coordinator for Notebook study jobs.
//!
//! Study generation runs on blocking Tauri workers. This scheduler limits how
//! many materials execute at once while reserving a fast lane for quick
//! artifacts (flashcards, quiz, table, mindmap) even when heavy jobs (podcast)
//! are active. Waiting workers poll cancellation through a condvar timeout so
//! cancelled or vault-switched jobs leave the queue promptly.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// Scheduling tier for a study material kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskTier {
    Quick,
    Standard,
    Heavy,
}

impl TaskTier {
    /// Maps a study material kind to its scheduling tier.
    pub fn from_kind(kind: &str) -> Self {
        match kind.trim().to_ascii_lowercase().as_str() {
            "slides" => Self::Standard,
            "podcast" => Self::Heavy,
            "flashcards" | "quiz" | "table" | "mindmap" => Self::Quick,
            _ => Self::Quick,
        }
    }

    /// Alias for [`TaskTier::from_kind`].
    pub fn for_kind(kind: &str) -> Self {
        Self::from_kind(kind)
    }

    /// Canonical wire spelling used by `study-task-progress`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Standard => "standard",
            Self::Heavy => "heavy",
        }
    }
}

/// Snapshot of scheduler counters, useful for diagnostics and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedulerCounts {
    pub active_total: usize,
    pub active_heavy: usize,
    pub queued_quick: usize,
    pub queued_standard: usize,
    pub queued_heavy: usize,
}

#[derive(Default)]
struct SchedulerState {
    active_total: usize,
    active_heavy: usize,
    queued_quick: usize,
    queued_standard: usize,
    queued_heavy: usize,
}

struct SchedulerInner {
    state: Mutex<SchedulerState>,
    wake: Condvar,
}

impl SchedulerInner {
    fn lock(&self) -> MutexGuard<'_, SchedulerState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Coordinates concurrent study material generation.
///
/// Use [`StudyTaskScheduler::global`] for process-wide scheduling, or
/// [`StudyTaskScheduler::new`] for isolated unit tests.
#[derive(Clone)]
pub struct StudyTaskScheduler {
    inner: Arc<SchedulerInner>,
}

impl Default for StudyTaskScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl StudyTaskScheduler {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SchedulerInner {
                state: Mutex::new(SchedulerState::default()),
                wake: Condvar::new(),
            }),
        }
    }

    /// Process-wide scheduler shared by every `study_generate` invocation.
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<StudyTaskScheduler> = OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    /// Number of study tasks currently holding a worker lease.
    pub fn active_workers(&self) -> usize {
        self.inner.lock().active_total
    }

    /// Snapshot of active and queued counters.
    pub fn counts(&self) -> SchedulerCounts {
        let state = self.inner.lock();
        SchedulerCounts {
            active_total: state.active_total,
            active_heavy: state.active_heavy,
            queued_quick: state.queued_quick,
            queued_standard: state.queued_standard,
            queued_heavy: state.queued_heavy,
        }
    }

    /// Waits for a worker slot in `tier` and returns a lease that releases the
    /// slot when dropped.
    ///
    /// `check_cancel` is polled immediately and then every 100 ms while the
    /// task is queued; the first error aborts the wait and dequeues the task.
    /// Worker bounds are clamped to `1..=8` and normalized so
    /// `effective_max >= min_workers`.
    pub fn acquire<F>(
        &self,
        tier: TaskTier,
        min_workers: usize,
        max_workers: usize,
        mut check_cancel: F,
    ) -> Result<WorkerLease, String>
    where
        F: FnMut() -> Result<(), String>,
    {
        let min = min_workers.clamp(1, 8);
        let effective_max = max_workers.clamp(1, 8).max(min);

        let mut queued = PendingGuard::new(&self.inner, tier);
        let mut state = self.inner.lock();
        loop {
            if let Err(error) = check_cancel() {
                // `queued` drops after `state` and removes the queue entry.
                return Err(error);
            }
            if can_admit(&state, tier, effective_max) {
                queued.consume(&mut state);
                state.active_total += 1;
                if tier == TaskTier::Heavy {
                    state.active_heavy += 1;
                }
                let lease = WorkerLease {
                    inner: Arc::clone(&self.inner),
                    tier,
                    active_workers: state.active_total,
                    effective_max,
                };
                drop(state);
                self.inner.wake.notify_all();
                return Ok(lease);
            }
            let (guard, _) = self
                .inner
                .wake
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
        }
    }
}

/// Admission rules for a single worker slot.
fn can_admit(state: &SchedulerState, tier: TaskTier, effective_max: usize) -> bool {
    if state.active_total >= effective_max {
        return false;
    }
    match tier {
        TaskTier::Quick | TaskTier::Standard => true,
        TaskTier::Heavy => {
            // A single-slot pool has no fast lane to reserve.
            if effective_max <= 1 {
                return true;
            }
            // Heavies may fill at most `effective_max - 1` slots, keeping one
            // slot available for Quick/Standard work.
            if state.active_heavy >= effective_max - 1 {
                return false;
            }
            // When only the reserved slot remains, an already-waiting Quick
            // task gets priority over a newly arriving Heavy task.
            if state.queued_quick > 0 && state.active_total + 1 >= effective_max {
                return false;
            }
            true
        }
    }
}

/// RAII guard for the per-tier queued counters.
struct PendingGuard<'a> {
    inner: &'a SchedulerInner,
    tier: TaskTier,
    active: bool,
}

impl<'a> PendingGuard<'a> {
    fn new(inner: &'a SchedulerInner, tier: TaskTier) -> Self {
        {
            let mut state = inner.lock();
            increment_queued(&mut state, tier);
        }
        Self {
            inner,
            tier,
            active: true,
        }
    }

    fn consume(&mut self, state: &mut SchedulerState) {
        if self.active {
            decrement_queued(state, self.tier);
            self.active = false;
        }
    }
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            {
                let mut state = self.inner.lock();
                decrement_queued(&mut state, self.tier);
            }
            self.inner.wake.notify_all();
        }
    }
}

fn increment_queued(state: &mut SchedulerState, tier: TaskTier) {
    match tier {
        TaskTier::Quick => state.queued_quick += 1,
        TaskTier::Standard => state.queued_standard += 1,
        TaskTier::Heavy => state.queued_heavy += 1,
    }
}

fn decrement_queued(state: &mut SchedulerState, tier: TaskTier) {
    let counter = match tier {
        TaskTier::Quick => &mut state.queued_quick,
        TaskTier::Standard => &mut state.queued_standard,
        TaskTier::Heavy => &mut state.queued_heavy,
    };
    *counter = counter.saturating_sub(1);
}

/// Active worker lease; dropping it releases the slot and wakes waiters.
pub struct WorkerLease {
    inner: Arc<SchedulerInner>,
    tier: TaskTier,
    /// Number of active workers including this lease when it was acquired.
    pub active_workers: usize,
    /// Effective maximum concurrency derived from normalized worker bounds.
    pub effective_max: usize,
}

impl WorkerLease {
    pub fn active_workers(&self) -> usize {
        self.active_workers
    }

    pub fn max_workers(&self) -> usize {
        self.effective_max
    }

    pub fn effective_max(&self) -> usize {
        self.effective_max
    }

    pub fn tier(&self) -> TaskTier {
        self.tier
    }

    /// Workers active now, and this lease's maximum.
    pub fn counts(&self) -> (usize, usize) {
        (self.inner.lock().active_total, self.effective_max)
    }
}

impl Drop for WorkerLease {
    fn drop(&mut self) {
        {
            let mut state = self.inner.lock();
            state.active_total = state.active_total.saturating_sub(1);
            if self.tier == TaskTier::Heavy {
                state.active_heavy = state.active_heavy.saturating_sub(1);
            }
        }
        self.inner.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Barrier};
    use std::thread;
    use std::time::Instant;

    #[test]
    fn task_tier_maps_material_kinds() {
        for kind in ["flashcards", "quiz", "table", "mindmap"] {
            assert_eq!(TaskTier::from_kind(kind), TaskTier::Quick);
            assert_eq!(TaskTier::from_kind(kind).as_str(), "quick");
        }
        assert_eq!(TaskTier::from_kind("slides"), TaskTier::Standard);
        assert_eq!(TaskTier::from_kind("slides").as_str(), "standard");
        assert_eq!(TaskTier::from_kind("podcast"), TaskTier::Heavy);
        assert_eq!(TaskTier::from_kind("podcast").as_str(), "heavy");
    }

    #[test]
    fn quick_tasks_run_concurrently_up_to_max_workers() {
        let scheduler = StudyTaskScheduler::new();
        let workers = 4;
        let barrier = Arc::new(Barrier::new(workers));
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let mut handles = Vec::new();
        for _ in 0..workers {
            let scheduler = scheduler.clone();
            let barrier = Arc::clone(&barrier);
            let tx = acquired_tx.clone();
            handles.push(thread::spawn(move || {
                let lease = scheduler
                    .acquire(TaskTier::Quick, 1, workers, || Ok(()))
                    .expect("quick lease");
                assert_eq!(lease.tier(), TaskTier::Quick);
                assert_eq!(lease.effective_max, workers);
                tx.send(lease.active_workers).unwrap();
                // Every worker must reach the barrier while still holding its
                // lease, proving all four execute concurrently.
                barrier.wait();
                drop(lease);
            }));
        }
        drop(acquired_tx);
        let mut active_counts = Vec::new();
        for _ in 0..workers {
            active_counts.push(
                acquired_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("all quick tasks should acquire concurrently"),
            );
        }
        active_counts.sort_unstable();
        assert_eq!(active_counts, vec![1, 2, 3, 4]);
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(scheduler.active_workers(), 0);
        let counts = scheduler.counts();
        assert_eq!(counts.active_total, 0);
        assert_eq!(counts.queued_quick, 0);
    }

    #[test]
    fn a_lease_reports_the_workers_that_are_active_now() {
        let scheduler = StudyTaskScheduler::new();
        let first = scheduler.acquire(TaskTier::Quick, 1, 4, || Ok(())).unwrap();
        let second = scheduler.acquire(TaskTier::Quick, 1, 4, || Ok(())).unwrap();
        assert_eq!((first.counts(), second.counts()), ((2, 4), (2, 4)));
        drop(second);
        assert_eq!(first.counts(), (1, 4));
    }

    #[test]
    fn quick_tasks_are_capped_at_max_workers() {
        let scheduler = StudyTaskScheduler::new();
        let first = scheduler.acquire(TaskTier::Quick, 1, 2, || Ok(())).unwrap();
        let second = scheduler.acquire(TaskTier::Quick, 1, 2, || Ok(())).unwrap();
        assert_eq!(second.active_workers, 2);

        let blocked = scheduler.clone();
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let lease = blocked.acquire(TaskTier::Quick, 1, 2, || Ok(()));
            let active = lease.as_ref().map(|l| l.active_workers).ok();
            let _ = tx.send(active);
            drop(lease);
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "third quick task must wait while both worker slots are busy"
        );
        drop(first);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Some(2));
        drop(second);
        handle.join().unwrap();
        assert_eq!(scheduler.active_workers(), 0);
    }

    #[test]
    fn heavy_task_reserves_a_fast_lane_slot_for_quick_tasks() {
        let scheduler = StudyTaskScheduler::new();
        let heavy = scheduler.acquire(TaskTier::Heavy, 1, 2, || Ok(())).unwrap();
        assert_eq!(heavy.active_workers, 1);
        assert_eq!(heavy.effective_max, 2);

        // A second heavy is held back so one slot stays free for the fast lane.
        let heavy_scheduler = scheduler.clone();
        let (heavy_tx, heavy_rx) = mpsc::channel();
        let heavy_waiter = thread::spawn(move || {
            let lease = heavy_scheduler.acquire(TaskTier::Heavy, 1, 2, || Ok(()));
            let _ = heavy_tx.send(());
            drop(lease);
        });
        assert!(
            heavy_rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "second heavy task must not occupy the reserved fast-lane slot"
        );

        // A quick task runs immediately alongside the running heavy task.
        let quick = scheduler
            .acquire(TaskTier::Quick, 1, 2, || Ok(()))
            .expect("quick task must take the reserved fast-lane slot");
        assert_eq!(quick.active_workers, 2);
        assert_eq!(quick.tier(), TaskTier::Quick);

        // Freeing the heavy slot lets the waiting heavy task run.
        drop(heavy);
        heavy_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("heavy task should proceed once a non-reserved slot opens");
        drop(quick);
        heavy_waiter.join().unwrap();
        assert_eq!(scheduler.active_workers(), 0);
    }

    #[test]
    fn cancellation_unblocks_a_waiting_task_cleanly() {
        let scheduler = StudyTaskScheduler::new();
        let blocker = scheduler.acquire(TaskTier::Heavy, 1, 1, || Ok(())).unwrap();

        let cancelled = Arc::new(AtomicBool::new(false));
        let waiter_scheduler = scheduler.clone();
        let waiter_cancelled = Arc::clone(&cancelled);
        let (tx, rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let result = waiter_scheduler.acquire(TaskTier::Quick, 1, 1, || {
                if waiter_cancelled.load(Ordering::SeqCst) {
                    Err("Operation cancelled".to_string())
                } else {
                    Ok(())
                }
            });
            let _ = tx.send(result.err());
        });

        // Let the waiter enter the queue and block on the busy pool.
        let deadline = Instant::now() + Duration::from_secs(2);
        while scheduler.counts().queued_quick == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(scheduler.counts().queued_quick, 1);
        assert!(rx.recv_timeout(Duration::from_millis(120)).is_err());

        cancelled.store(true, Ordering::SeqCst);
        let error = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("cancellation should end the wait promptly")
            .expect("cancelled task should return an error");
        assert_eq!(error, "Operation cancelled");
        wait_for_zero_queued(&scheduler);
        assert_eq!(scheduler.counts().queued_quick, 0);
        drop(blocker);
        waiter.join().unwrap();
        assert_eq!(scheduler.active_workers(), 0);
        // The scheduler remains usable after cancellation.
        let lease = scheduler.acquire(TaskTier::Quick, 1, 1, || Ok(())).unwrap();
        assert_eq!(lease.active_workers, 1);
    }

    #[test]
    fn worker_bounds_are_normalized_and_single_slot_allows_heavy() {
        let scheduler = StudyTaskScheduler::new();
        let normalized = scheduler
            .acquire(TaskTier::Heavy, 3, 1, || Ok(()))
            .expect("normalized worker bounds allow a heavy task");
        assert_eq!(normalized.effective_max, 3);
        drop(normalized);
        let single = scheduler
            .acquire(TaskTier::Heavy, 1, 1, || Ok(()))
            .expect("single-slot pool must allow a heavy task");
        assert_eq!(single.effective_max, 1);
        assert_eq!(single.active_workers, 1);
        drop(single);
    }

    fn wait_for_zero_queued(scheduler: &StudyTaskScheduler) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while scheduler.counts().queued_quick != 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }
}
