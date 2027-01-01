//! Turns at the embedding model. One model run is made at a time, and whoever
//! waits for a person goes before the work that nobody waits for: a search
//! waits for at most the run already under way.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// A search or another question somebody is waiting on.
    Query,
    /// The note just saved.
    Note,
    /// The backfill.
    Background,
}

/// How often a waiter looks whether it has been given up.
const LOOK_AGAIN: Duration = Duration::from_millis(5);

#[derive(Default)]
struct State {
    busy: bool,
    waiting: [usize; 3],
}

#[derive(Default)]
pub struct ModelGate {
    state: Mutex<State>,
    free: Condvar,
}

/// The turn at the model, until dropped.
pub struct Turn<'a>(&'a ModelGate);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.state().busy = false;
        self.0.free.notify_all();
    }
}

impl ModelGate {
    /// The gate of the one model the process loads.
    pub fn shared() -> &'static ModelGate {
        static GATE: std::sync::OnceLock<ModelGate> = std::sync::OnceLock::new();
        GATE.get_or_init(Default::default)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the model. `wanted` fails once the caller no longer is.
    pub fn turn(
        &self,
        priority: Priority,
        wanted: impl Fn() -> Result<(), String>,
    ) -> Result<Turn<'_>, String> {
        let rank = priority as usize;
        let mut state = self.state();
        state.waiting[rank] += 1;
        let outcome = loop {
            // Asked with the gate unlocked: the answer can take as long as the
            // database does, and nobody else is to wait for that.
            drop(state);
            let asked = wanted();
            state = self.state();
            if let Err(error) = asked {
                break Err(error);
            }
            if !state.busy && state.waiting[..rank].iter().all(|&n| n == 0) {
                break Ok(());
            }
            state = self
                .free
                .wait_timeout(state, LOOK_AGAIN)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        state.waiting[rank] -= 1;
        match outcome {
            Ok(()) => {
                state.busy = true;
                Ok(Turn(self))
            }
            Err(error) => {
                // Less urgent waiters may have been held back by this one.
                self.free.notify_all();
                Err(error)
            }
        }
    }

    /// One model run per input, each on a turn of its own. `between` runs
    /// before every turn, while the model is free for others.
    pub fn run_each<T, R>(
        &self,
        priority: Priority,
        inputs: &[T],
        between: impl Fn() -> Result<(), String>,
        mut model: impl FnMut(&T) -> Result<R, String>,
    ) -> Result<Vec<R>, String> {
        let mut out = Vec::with_capacity(inputs.len());
        for input in inputs {
            between()?;
            let _turn = self.turn(priority, crate::knowledge::jobs::checkpoint)?;
            out.push(model(input)?);
        }
        Ok(out)
    }

    #[cfg(test)]
    fn waiting(&self, priority: Priority) -> usize {
        self.state().waiting[priority as usize]
    }
}

/// Hears how many of the inputs of one call are done, and how many there are.
type Between = Rc<dyn Fn(usize, usize) -> Result<(), String>>;

thread_local! {
    static BACKGROUND: RefCell<Option<Between>> = const { RefCell::new(None) };
}

/// Runs `work` as background work: its model runs wait for everyone else's,
/// and `between` runs before each.
pub fn in_background<T>(
    between: impl Fn(usize, usize) -> Result<(), String> + 'static,
    work: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<Between>);
    impl Drop for Restore {
        fn drop(&mut self) {
            BACKGROUND.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(BACKGROUND.with(|slot| slot.borrow_mut().replace(Rc::new(between))));
    work()
}

/// What runs between the model runs of this thread, if its work is background
/// work.
pub fn background() -> Option<Between> {
    BACKGROUND.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;

    /// A model that runs until told to finish.
    struct SlowLoop {
        started: mpsc::Receiver<()>,
        finish: mpsc::Sender<()>,
        done: Arc<AtomicUsize>,
        thread: std::thread::JoinHandle<Result<Vec<()>, String>>,
    }

    fn slow_loop(gate: Arc<ModelGate>, priority: Priority, chunks: usize) -> SlowLoop {
        let (started_tx, started) = mpsc::channel();
        let (finish, finish_rx) = mpsc::channel::<()>();
        let done = Arc::new(AtomicUsize::new(0));
        let counted = done.clone();
        let thread = std::thread::spawn(move || {
            gate.run_each(
                priority,
                &vec![(); chunks],
                || Ok(()),
                |_| {
                    let _ = started_tx.send(());
                    // A dropped sender lets the rest run through.
                    let _ = finish_rx.recv();
                    counted.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
        });
        SlowLoop { started, finish, done, thread }
    }

    fn until(done: impl Fn() -> bool) {
        while !done() {
            std::thread::yield_now();
        }
    }

    /// Chunks the loop finished between the request and the answer.
    fn chunks_waited(holder: Priority, caller: Priority) -> usize {
        let gate = Arc::new(ModelGate::default());
        let background = slow_loop(gate.clone(), holder, 20);
        let mut most = 0;
        background.started.recv().unwrap();
        // Several requests, one after another, each in the middle of a chunk.
        for _ in 0..5 {
            let before = background.done.load(Ordering::SeqCst);
            let asked = {
                let (gate, done) = (gate.clone(), background.done.clone());
                std::thread::spawn(move || {
                    let _turn = gate.turn(caller, || Ok(())).unwrap();
                    done.load(Ordering::SeqCst)
                })
            };
            until(|| gate.waiting(caller) == 1);
            background.finish.send(()).unwrap();
            // Chunks started before the answer are let through and counted.
            while !asked.is_finished() {
                if background.started.recv_timeout(Duration::from_millis(1)).is_ok() {
                    let _ = background.finish.send(());
                }
            }
            most = most.max(asked.join().unwrap() - before);
            // The next chunk is under way.
            if background.started.recv().is_err() {
                break;
            }
        }
        drop(background.finish);
        background.thread.join().unwrap().unwrap();
        assert_eq!(background.done.load(Ordering::SeqCst), 20);
        most
    }

    #[test]
    fn a_search_waits_for_one_chunk_of_the_background_job() {
        assert_eq!(chunks_waited(Priority::Background, Priority::Query), 1);
    }

    #[test]
    fn a_saved_note_goes_before_the_background_job() {
        assert_eq!(chunks_waited(Priority::Background, Priority::Note), 1);
    }

    #[test]
    fn a_search_goes_before_the_rest_of_a_saved_note() {
        assert_eq!(chunks_waited(Priority::Note, Priority::Query), 1);
    }

    #[test]
    fn a_search_given_up_stops_waiting() {
        let gate = Arc::new(ModelGate::default());
        let held = gate.turn(Priority::Background, || Ok(())).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (gate, cancelled) = (gate.clone(), cancelled.clone());
            std::thread::spawn(move || {
                gate.turn(Priority::Query, || {
                    if cancelled.load(Ordering::SeqCst) {
                        Err("CANCELLED".to_string())
                    } else {
                        Ok(())
                    }
                })
                .map(|_| ())
            })
        };
        until(|| gate.waiting(Priority::Query) == 1);
        cancelled.store(true, Ordering::SeqCst);
        // The model is still held: only giving up can end the wait.
        assert_eq!(waiter.join().unwrap(), Err("CANCELLED".to_string()));
        assert_eq!(gate.waiting(Priority::Query), 0);
        drop(held);
    }

    #[test]
    fn a_waiter_looking_whether_it_is_wanted_holds_nobody_up() {
        let gate = Arc::new(ModelGate::default());
        let (looking_tx, looking) = mpsc::channel();
        let (answer, answered) = mpsc::channel::<()>();
        let slow = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                gate.turn(Priority::Background, || {
                    let _ = looking_tx.send(());
                    // A job asking the database whether it was cancelled.
                    let _ = answered.recv();
                    Ok(())
                })
                .map(|_| ())
            })
        };
        looking.recv().unwrap();
        let (got_tx, got) = mpsc::channel();
        let other = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                drop(gate.turn(Priority::Query, || Ok(())).unwrap());
                got_tx.send(()).unwrap();
            })
        };
        // The limit only keeps a failure from hanging.
        let turned = got.recv_timeout(Duration::from_secs(20));
        drop(answer);
        slow.join().unwrap().unwrap();
        other.join().unwrap();
        assert!(turned.is_ok(), "held up by a waiter looking");
    }

    #[test]
    fn background_work_is_marked_only_while_it_runs() {
        assert!(background().is_none());
        in_background(|_, _| Ok(()), || assert!(background().is_some()));
        assert!(background().is_none());
    }
}
