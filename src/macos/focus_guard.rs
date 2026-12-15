//! Non-blocking focus guard for macOS background mode.
//!
//! Some apps activate themselves or another app during or shortly after an
//! agent action (Chrome opening a `<select>` popup or a window, a Dock item
//! opening its app). Background mode must never leave the user typing into
//! something else.
//!
//! Instead of sleeping synchronously on the action thread, one dedicated
//! background thread watches the frontmost app at `[0, 40, 120, 270]` ms
//! after the most recent action finishes (matching the original `[0, 40, 80,
//! 150]` ms pause sequence). Consecutive actions extend the watch window from
//! the latest action without stacking delays and without re-capturing the
//! baseline while a window is open (so a thief cannot be adopted as the
//! user's app).
//!
//! Across a continuous, uninterrupted burst (actions arriving < 270 ms apart),
//! the baseline is held for at most [`MAX_BASELINE_AGE`] (3 s) before the
//! next action re-samples the frontmost app — refusing to adopt the agent's
//! own `target` app if it wasn't the original baseline. That prevents fighting
//! a user forever if they intentionally switch apps during a long burst.

use std::{
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Cumulative probe offsets after an action ends, matching the original
/// `[0, 40, 80, 150]` ms sleeps (total detection window: 270 ms).
pub(crate) const PROBE_OFFSETS: [Duration; 4] = [
    Duration::from_millis(0),
    Duration::from_millis(40),
    Duration::from_millis(120),
    Duration::from_millis(270),
];

/// Maximum time one baseline pid is pinned across an uninterrupted burst of
/// actions before the next action may re-sample `frontmost_pid()`.
pub(crate) const MAX_BASELINE_AGE: Duration = Duration::from_secs(3);

/// Outcome of attempting to return the front to the user's app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreOutcome {
    /// Focus was returned (or the app is still alive and should keep being guarded).
    Restored,
    /// The baseline process no longer exists; stop guarding it.
    ProcessGone,
}

type FrontmostFn = Arc<dyn Fn() -> Option<u32> + Send + Sync>;
type RestoreFn = Arc<dyn Fn(u32) -> RestoreOutcome + Send + Sync>;
type LogFn = Arc<dyn Fn(Option<u32>, u32) + Send + Sync>;

struct Shared {
    state: Mutex<GuardState>,
    cv: Condvar,
}

struct GuardState {
    in_flight: usize,
    watching: bool,
    baseline: Option<u32>,
    baseline_since: Option<Instant>,
    generation: u64,
    last_action_end: Option<Instant>,
    shutting_down: bool,
}

impl Default for GuardState {
    fn default() -> Self {
        Self {
            in_flight: 0,
            watching: false,
            baseline: None,
            baseline_since: None,
            generation: 0,
            last_action_end: None,
            shutting_down: false,
        }
    }
}

pub(crate) struct FocusGuard {
    shared: Arc<Shared>,
    frontmost: FrontmostFn,
    max_baseline_age: Duration,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl FocusGuard {
    pub(crate) fn new(
        frontmost: impl Fn() -> Option<u32> + Send + Sync + 'static,
        restore: impl Fn(u32) -> RestoreOutcome + Send + Sync + 'static,
    ) -> Self {
        Self::with_config(
            frontmost,
            restore,
            |thief, user| {
                eprintln!(
                    "focus guard: pid {thief:?} took the front during an agent action; gave it back to pid {user}"
                );
            },
            PROBE_OFFSETS,
            MAX_BASELINE_AGE,
        )
    }

    pub(crate) fn with_config(
        frontmost: impl Fn() -> Option<u32> + Send + Sync + 'static,
        restore: impl Fn(u32) -> RestoreOutcome + Send + Sync + 'static,
        log_restore: impl Fn(Option<u32>, u32) + Send + Sync + 'static,
        probe_offsets: [Duration; 4],
        max_baseline_age: Duration,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(GuardState::default()),
            cv: Condvar::new(),
        });
        let frontmost: FrontmostFn = Arc::new(frontmost);
        let restore: RestoreFn = Arc::new(restore);
        let log_restore: LogFn = Arc::new(log_restore);

        let worker_shared = Arc::clone(&shared);
        let worker_frontmost = Arc::clone(&frontmost);
        let handle = thread::Builder::new()
            .name("macos-focus-guard".to_string())
            .spawn(move || {
                worker_loop(
                    worker_shared,
                    worker_frontmost,
                    restore,
                    log_restore,
                    probe_offsets,
                );
            })
            .expect("spawn macos focus guard thread");

        Self {
            shared,
            frontmost,
            max_baseline_age,
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Runs `action` against `target` without blocking for the post-action
    /// focus watch. Returns `action`'s result as soon as `action` completes.
    pub(crate) fn guard<T>(&self, target: u32, action: impl FnOnce() -> T) -> T {
        let _token = self.begin_action(target);
        action()
    }

    /// Returns the baseline pid currently held by an active watch window, if
    /// any, without doing an AX IPC.
    pub(crate) fn active_baseline(&self) -> Option<u32> {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.in_flight > 0 || state.watching)
            .then_some(state.baseline)
            .flatten()
    }

    /// Waits until any in-flight action and pending post-action watch window
    /// have completed.
    pub(crate) fn flush(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.in_flight > 0 || state.watching {
            state = self
                .shared
                .cv
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Flushes any pending watch window, stops the background thread and joins
    /// it. Idempotent.
    pub(crate) fn shutdown(&self) {
        self.flush();
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutting_down = true;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }

    fn begin_action(&self, target: u32) -> ActionToken<'_> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let active = state.in_flight > 0 || state.watching;
        let expired = state
            .baseline_since
            .is_some_and(|since| since.elapsed() >= self.max_baseline_age);
        let old_baseline = state.baseline;

        // Mark in-flight before releasing the lock so the watcher cannot
        // expire and drop an active baseline while we sample `frontmost`.
        state.in_flight += 1;
        let token = ActionToken { guard: self };

        if !active {
            // Capture the user's frontmost app outside the lock so the
            // watcher is never blocked on AX IPC.
            drop(state);
            let current = (self.frontmost)();
            state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.watching && state.baseline.is_none() {
                state.baseline = current;
                state.baseline_since = current.map(|_| Instant::now());
            }
        } else if expired {
            // Long uninterrupted burst: re-sample so a user who genuinely
            // switched apps mid-burst is not fought forever, but never adopt
            // the agent's own target app if it was not already the baseline.
            drop(state);
            let current = (self.frontmost)();
            state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pid) = current {
                if (pid != target || old_baseline == Some(target)) && state.baseline != Some(pid) {
                    state.baseline = Some(pid);
                    state.baseline_since = Some(Instant::now());
                }
            }
        }

        token
    }

    fn end_action(&self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.baseline.is_some() {
            state.watching = true;
            state.generation = state.generation.wrapping_add(1);
            state.last_action_end = Some(Instant::now());
            self.shared.cv.notify_all();
        } else if state.in_flight == 0 {
            state.watching = false;
            self.shared.cv.notify_all();
        }
    }
}

impl Drop for FocusGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ActionToken<'a> {
    guard: &'a FocusGuard,
}

impl Drop for ActionToken<'_> {
    fn drop(&mut self) {
        self.guard.end_action();
    }
}

fn worker_loop(
    shared: Arc<Shared>,
    frontmost: FrontmostFn,
    restore: RestoreFn,
    log_restore: LogFn,
    probe_offsets: [Duration; 4],
) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let mut tracked_gen: u64 = 0;
    let mut next_step: usize = 0;

    loop {
        while !state.watching {
            if state.shutting_down && state.in_flight == 0 {
                return;
            }
            state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }

        if state.generation != tracked_gen {
            tracked_gen = state.generation;
            next_step = 0;
        }

        if next_step >= probe_offsets.len() {
            if state.in_flight > 0 {
                state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            state.watching = false;
            state.baseline = None;
            state.baseline_since = None;
            shared.cv.notify_all();
            continue;
        }

        let Some(user) = state.baseline else {
            if state.in_flight == 0 {
                state.watching = false;
                state.baseline_since = None;
                shared.cv.notify_all();
            } else {
                state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            continue;
        };

        let anchor = state.last_action_end.unwrap_or_else(Instant::now);
        let due = anchor + probe_offsets[next_step];
        let now = Instant::now();
        if now < due {
            let (guard, _) = shared
                .cv
                .wait_timeout(state, due - now)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
            continue;
        }

        let step_gen = tracked_gen;
        drop(state);

        let current = frontmost();
        let mut baseline_gone = false;
        if current.is_some() && current != Some(user) {
            // Re-verify baseline did not legitimately change while unlocked.
            let still_same_baseline = shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .baseline
                == Some(user);
            if still_same_baseline {
                match restore(user) {
                    RestoreOutcome::Restored => log_restore(current, user),
                    RestoreOutcome::ProcessGone => baseline_gone = true,
                }
            }
        }

        state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if baseline_gone && state.baseline == Some(user) {
            state.baseline = None;
            state.baseline_since = None;
            if state.in_flight == 0 {
                state.watching = false;
                shared.cv.notify_all();
            }
            continue;
        }
        if state.generation == step_gen {
            next_step += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const FAST_OFFSETS: [Duration; 4] = [
        Duration::from_millis(0),
        Duration::from_millis(20),
        Duration::from_millis(50),
        Duration::from_millis(100),
    ];

    fn make_harness(
        initial_front: u32,
        offsets: [Duration; 4],
        max_age: Duration,
    ) -> (
        FocusGuard,
        Arc<AtomicU32>,
        Arc<Mutex<Vec<(Option<u32>, u32)>>>,
        Arc<AtomicUsize>,
    ) {
        let front = Arc::new(AtomicU32::new(initial_front));
        let restores = Arc::new(Mutex::new(Vec::new()));
        let frontmost_calls = Arc::new(AtomicUsize::new(0));

        let f_front = Arc::clone(&front);
        let f_calls = Arc::clone(&frontmost_calls);
        let r_front = Arc::clone(&front);
        let l_restores = Arc::clone(&restores);

        let guard = FocusGuard::with_config(
            move || {
                f_calls.fetch_add(1, Ordering::SeqCst);
                let pid = f_front.load(Ordering::SeqCst);
                (pid != 0).then_some(pid)
            },
            move |user| {
                r_front.store(user, Ordering::SeqCst);
                RestoreOutcome::Restored
            },
            move |thief, user| {
                l_restores.lock().unwrap().push((thief, user));
            },
            offsets,
            max_age,
        );
        (guard, front, restores, frontmost_calls)
    }

    #[test]
    fn action_returns_without_blocking_while_delayed_steal_is_still_reverted() {
        let (guard, front, restores, _) =
            make_harness(100, FAST_OFFSETS, Duration::from_secs(3));

        let started = Instant::now();
        let steal_front = Arc::clone(&front);
        let out = guard.guard(200, move || {
            // Simulate a delayed steal landing ~30 ms after the action finishes.
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(30));
                steal_front.store(200, Ordering::SeqCst);
            });
            42
        });
        let action_elapsed = started.elapsed();

        assert_eq!(out, 42);
        assert!(
            action_elapsed < Duration::from_millis(30),
            "action blocked for {action_elapsed:?} instead of returning immediately"
        );

        // Flushing waits out the watch window so the delayed steal is caught.
        guard.flush();
        assert_eq!(front.load(Ordering::SeqCst), 100);
        assert_eq!(*restores.lock().unwrap(), vec![(Some(200), 100)]);
    }

    #[test]
    fn burst_does_not_adopt_thief_as_baseline() {
        let (guard, front, restores, _) =
            make_harness(100, FAST_OFFSETS, Duration::from_secs(3));

        // First action: user starts in pid 100, thief pid 200 grabs focus during it.
        guard.guard(200, || {
            front.store(200, Ordering::SeqCst);
        });

        // Second action runs immediately while thief pid 200 may still be frontmost.
        // A broken implementation that re-reads frontmost_pid() here would adopt
        // pid 200 as the baseline and leave the user stuck in the thief app.
        front.store(200, Ordering::SeqCst);
        guard.guard(200, || {});

        guard.flush();
        assert_eq!(
            front.load(Ordering::SeqCst),
            100,
            "thief pid 200 was adopted instead of restoring user pid 100"
        );
        assert!(
            !restores.lock().unwrap().is_empty(),
            "watch must have restored focus at least once"
        );
        assert!(
            restores.lock().unwrap().iter().all(|&(_, user)| user == 100),
            "every restore must target original user pid 100: {:?}",
            *restores.lock().unwrap()
        );
    }

    #[test]
    fn consecutive_actions_extend_watch_window_from_last_action() {
        let (guard, front, restores, _) =
            make_harness(100, FAST_OFFSETS, Duration::from_secs(3));

        // Action 1 at t = 0; watch would expire at t = 100 ms.
        guard.guard(200, || {});
        // Action 2 at t = 70 ms extends the window to t = 170 ms.
        thread::sleep(Duration::from_millis(70));
        guard.guard(200, || {});

        // Steal lands at t = 130 ms (after action 1's window, inside action 2's).
        thread::sleep(Duration::from_millis(60));
        front.store(200, Ordering::SeqCst);

        guard.flush();
        assert_eq!(front.load(Ordering::SeqCst), 100);
        assert_eq!(*restores.lock().unwrap(), vec![(Some(200), 100)]);
    }

    #[test]
    fn flush_waits_for_pending_watch_before_exit() {
        let (guard, front, restores, _) =
            make_harness(100, FAST_OFFSETS, Duration::from_secs(3));

        let steal_front = Arc::clone(&front);
        guard.guard(200, move || {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(60));
                steal_front.store(200, Ordering::SeqCst);
            });
        });

        let flush_start = Instant::now();
        guard.flush();
        let waited = flush_start.elapsed();

        assert!(
            waited >= Duration::from_millis(85),
            "flush returned after only {waited:?}; watch window was skipped"
        );
        assert_eq!(front.load(Ordering::SeqCst), 100);
        assert_eq!(*restores.lock().unwrap(), vec![(Some(200), 100)]);
    }

    #[test]
    fn long_burst_adopts_intentional_user_switch_after_max_age_but_never_target() {
        let (guard, front, _, _) =
            make_harness(100, FAST_OFFSETS, Duration::from_millis(60));

        // Start burst with user in pid 100, target is pid 200.
        guard.guard(200, || {});
        thread::sleep(Duration::from_millis(70));

        // Past max_age, if target pid 200 stole focus, it must NOT be adopted.
        front.store(200, Ordering::SeqCst);
        guard.guard(200, || {});
        assert_eq!(guard.active_baseline(), Some(100));

        // Past max_age, if the user switched to a third app pid 300, adopt it.
        front.store(300, Ordering::SeqCst);
        guard.guard(200, || {});
        assert_eq!(guard.active_baseline(), Some(300));

        guard.flush();
        assert_eq!(front.load(Ordering::SeqCst), 300);
    }

    #[test]
    fn shutdown_when_idle_returns_immediately() {
        let (guard, _, _, _) = make_harness(100, FAST_OFFSETS, Duration::from_secs(3));
        let start = Instant::now();
        guard.shutdown();
        assert!(start.elapsed() < Duration::from_millis(50));
    }
}
