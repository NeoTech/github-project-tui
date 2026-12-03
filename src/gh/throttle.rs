//! A process-wide brake on how fast `gh` is called.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const HOUR: Duration = Duration::from_secs(3600);

struct State {
    running: usize,
    parallel: usize,
    spacing: Duration,
    next_start: Option<Instant>,
    recent: VecDeque<Instant>,
}

pub struct Limiter {
    state: Mutex<State>,
    freed: Condvar,
}

/// Held while a call runs.
pub struct Permit<'a>(&'a Limiter);

impl Limiter {
    pub const fn new() -> Self {
        Limiter {
            state: Mutex::new(State {
                running: 0,
                parallel: 4,
                spacing: Duration::ZERO,
                next_start: None,
                recent: VecDeque::new(),
            }),
            freed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // The state stays consistent even if a holder panicked.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn configure(&self, parallel: usize, spacing: Duration) {
        let mut s = self.lock();
        s.parallel = parallel.max(1);
        s.spacing = spacing;
        s.next_start = None;
        self.freed.notify_all();
    }

    /// Blocks until a call may start.
    pub fn acquire(&self) -> Permit<'_> {
        let mut s = self.lock();
        while s.running >= s.parallel {
            s = self.freed.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        let now = Instant::now();
        let start = s.next_start.map_or(now, |t| t.max(now));
        s.next_start = Some(start + s.spacing);
        s.running += 1;
        s.recent.push_back(start);
        prune(&mut s.recent, now);
        drop(s);
        std::thread::sleep(start.saturating_duration_since(now));
        Permit(self)
    }

    pub fn calls_last_hour(&self) -> usize {
        let mut s = self.lock();
        prune(&mut s.recent, Instant::now());
        s.recent.len()
    }
}

fn prune(recent: &mut VecDeque<Instant>, now: Instant) {
    while recent
        .front()
        .is_some_and(|&t| now.saturating_duration_since(t) > HOUR)
    {
        recent.pop_front();
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.lock().running -= 1;
        self.0.freed.notify_one();
    }
}

pub static LIMITER: Limiter = Limiter::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_calls_and_counts_them() {
        let limiter = Limiter::new();
        limiter.configure(2, Duration::from_millis(30));
        let started = Instant::now();
        for _ in 0..3 {
            drop(limiter.acquire());
        }
        assert!(started.elapsed() >= Duration::from_millis(60));
        assert_eq!(limiter.calls_last_hour(), 3);
    }

    #[test]
    fn limits_parallel_calls() {
        let limiter = Limiter::new();
        limiter.configure(1, Duration::ZERO);
        let held = limiter.acquire();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _second = limiter.acquire();
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(40)).is_err());
            drop(held);
            assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
        });
    }
}
