//! Small concurrency helpers shared by the controller and background workers:
//! bounded join waits (so shutdown can never hang on a wedged thread) and a
//! broadcast shutdown signal that wakes sleeping workers immediately.

use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Wait for `handle` to finish, but never longer than `timeout`.
/// Returns `true` when the thread was joined. On timeout the handle is dropped
/// (detaching the thread) so the caller — and the process — can exit promptly.
pub fn join_with_timeout(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if handle.is_finished() {
            let _ = handle.join();
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Cloneable one-way stop signal: `stop()` sets the flag and wakes every
/// thread currently waiting in `wait_timeout`.
#[derive(Clone, Default)]
pub struct ShutdownSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl ShutdownSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        let (lock, cv) = &*self.inner;
        *lock.lock() = true;
        cv.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        *self.inner.0.lock()
    }

    /// Sleep up to `duration`, waking early on stop. Returns `true` if stopped.
    pub fn wait_timeout(&self, duration: Duration) -> bool {
        let (lock, cv) = &*self.inner;
        let mut stopped = lock.lock();
        if !*stopped {
            cv.wait_for(&mut stopped, duration);
        }
        *stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    #[test]
    fn join_with_timeout_returns_true_for_finished_thread() {
        let h = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(10)));
        assert!(join_with_timeout(h, Duration::from_secs(2)));
    }

    #[test]
    fn shutdown_signal_wakes_all_waiters() {
        let sig = ShutdownSignal::new();
        let woke = Arc::new(AtomicU32::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let s = sig.clone();
            let w = woke.clone();
            handles.push(std::thread::spawn(move || {
                if s.wait_timeout(Duration::from_secs(30)) {
                    w.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }
        std::thread::sleep(Duration::from_millis(30));
        let t0 = Instant::now();
        sig.stop();
        for h in handles {
            assert!(join_with_timeout(h, Duration::from_secs(2)));
        }
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(woke.load(Ordering::SeqCst), 4);
        assert!(sig.is_stopped());
        assert!(sig.wait_timeout(Duration::from_millis(1)));
    }

    #[test]
    fn shutdown_signal_times_out_when_not_stopped() {
        let sig = ShutdownSignal::new();
        let t0 = Instant::now();
        assert!(!sig.wait_timeout(Duration::from_millis(25)));
        assert!(t0.elapsed() >= Duration::from_millis(20));
        assert!(!sig.is_stopped());
    }

    #[test]
    fn join_with_timeout_does_not_wait_for_wedged_thread() {
        let release = Arc::new(AtomicBool::new(false));
        let r = release.clone();
        let h = std::thread::spawn(move || {
            while !r.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let t0 = Instant::now();
        assert!(!join_with_timeout(h, Duration::from_millis(40)));
        assert!(t0.elapsed() < Duration::from_millis(400));
        release.store(true, Ordering::Release);
    }
}
