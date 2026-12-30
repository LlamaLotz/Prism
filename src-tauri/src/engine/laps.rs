//! Stage timings of a search, collected only in test builds (the million-note
//! measurement prints them).

pub struct Lap(#[cfg(test)] std::time::Instant);

#[cfg(test)]
thread_local! {
    static TAKEN: std::cell::RefCell<Vec<(&'static str, f64)>> = Default::default();
}

impl Lap {
    pub fn start() -> Self {
        Lap(
            #[cfg(test)]
            std::time::Instant::now(),
        )
    }

    /// Ends the current stage and starts the next.
    pub fn mark(&mut self, _stage: &'static str) {
        #[cfg(test)]
        {
            let spent = self.0.elapsed().as_secs_f64() * 1000.0;
            TAKEN.with(|taken| taken.borrow_mut().push((_stage, spent)));
            self.0 = std::time::Instant::now();
        }
    }
}

/// The stages recorded on this thread since the last call.
#[cfg(test)]
pub fn take() -> Vec<(&'static str, f64)> {
    TAKEN.with(|taken| std::mem::take(&mut *taken.borrow_mut()))
}
