//! Watchdog arithmetic for the keyboard hook, kept free of Win32 so it is tested anywhere.
//!
//! Three things can go wrong silently. The hook thread can stop pumping messages (the
//! hook callback or message loop is stuck), after which Windows stops calling the hook.
//! Windows can also remove an LL hook without telling us (a callback ran past its
//! time-out). And the whole process can stall. The `Beats` are plain atomics so the
//! watchdog never needs the service lock to judge health.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Hook thread silent for this long: release everything.
pub const STALL_MS: u64 = 1000;
/// No key traffic for this long: prove the hook is still installed with a probe key.
pub const PROBE_IDLE_MS: u64 = 2000;
/// A probe the hook has not seen after this long means the hook is gone.
pub const PROBE_WAIT_MS: u64 = 500;

/// Milliseconds on one monotonic clock for the whole process.
pub fn now_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[derive(Default)]
pub struct Beats {
    /// The hook is meant to be installed.
    pub active: AtomicBool,
    /// Last timer tick of the hook thread's message loop.
    pub pump: AtomicU64,
    /// Last time the hook callback ran for any event, probe included.
    pub hook: AtomicU64,
    /// Lets the watchdog sleep, not poll, while no hook is installed. Never held with the service lock.
    armed: (Mutex<()>, Condvar),
}

impl Beats {
    pub fn arm(&self, now: u64) {
        self.pump.store(now, Relaxed);
        self.hook.store(now, Relaxed);
        self.active.store(true, Relaxed);
        let _held = self.armed.0.lock().unwrap_or_else(|e| e.into_inner());
        self.armed.1.notify_all();
    }
    /// Blocks while no hook is installed; returns at once while one is.
    pub fn wait_armed(&self) {
        let mut held = self.armed.0.lock().unwrap_or_else(|e| e.into_inner());
        while !self.active.load(Relaxed) {
            held = self.armed.1.wait(held).unwrap_or_else(|e| e.into_inner());
        }
    }
    pub fn disarm(&self) {
        self.active.store(false, Relaxed);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Healthy,
    /// The caller injects the probe key now.
    SendProbe,
    HookThreadStalled,
    HookRemoved,
}

#[derive(Default)]
pub struct Guard {
    probe_sent: Option<u64>,
}

impl Guard {
    pub fn check(&mut self, beats: &Beats, now: u64) -> Verdict {
        if !beats.active.load(Relaxed) {
            self.probe_sent = None;
            return Verdict::Healthy;
        }
        let (pump, hook) = (beats.pump.load(Relaxed), beats.hook.load(Relaxed));
        if now.saturating_sub(pump) >= STALL_MS {
            return Verdict::HookThreadStalled;
        }
        if let Some(sent) = self.probe_sent {
            if hook >= sent {
                self.probe_sent = None;
            } else if now.saturating_sub(sent) >= PROBE_WAIT_MS {
                self.probe_sent = None;
                return Verdict::HookRemoved;
            }
            return Verdict::Healthy;
        }
        if now.saturating_sub(hook) >= PROBE_IDLE_MS {
            self.probe_sent = Some(now);
            return Verdict::SendProbe;
        }
        Verdict::Healthy
    }
}

/// One request to start the hook at a time, handed from the thread that asks to the hook
/// thread that does it.
///
/// Windows may take longer to start a hook than the asker is willing to wait. A hook that
/// arrives after that must never count as running: nobody would arm the watchdog for it, and
/// the next asker would be told remapping is on while the hook is being taken down again. So
/// the hook thread records a new hook only through [`InstallRequests::finish`], under the same
/// lock the asker gives up under.
#[derive(Default)]
pub struct InstallRequests {
    turn: Mutex<()>,
    pending: Mutex<Pending>,
    answered: Condvar,
}

#[derive(Default)]
struct Pending {
    /// The request an asker is waiting on right now.
    wanted: Option<usize>,
    issued: usize,
    answer: Option<Result<(), String>>,
}

/// The right to ask, held by one thread at a time.
pub struct Turn<'a> {
    requests: &'a InstallRequests,
    _held: MutexGuard<'a, ()>,
}

impl InstallRequests {
    /// Waits until no other thread is asking. What the caller reads about the hook while it
    /// holds the turn is settled: no request is in flight that could still change it.
    pub fn turn(&self) -> Turn<'_> {
        Turn { requests: self, _held: self.turn.lock().unwrap_or_else(|e| e.into_inner()) }
    }

    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hook thread: is anyone still waiting for request `id`?
    pub fn wanted(&self, id: usize) -> bool {
        self.pending().wanted == Some(id)
    }

    /// Hook thread: the outcome of request `id`. While its asker still waits, `record` runs
    /// (for a hook that started) and the answer is handed over, all under one lock; the result
    /// is `true`. `false` means the asker gave up: nothing was recorded, and the caller takes
    /// down whatever it started.
    pub fn finish(&self, id: usize, outcome: Result<(), String>, record: impl FnOnce()) -> bool {
        let mut pending = self.pending();
        if pending.wanted != Some(id) {
            return false;
        }
        if outcome.is_ok() {
            record();
        }
        pending.answer = Some(outcome);
        self.answered.notify_all();
        true
    }
}

impl Turn<'_> {
    /// Opens a new request and returns its number, to be handed to the hook thread.
    pub fn open(&self) -> usize {
        let mut pending = self.requests.pending();
        pending.issued += 1;
        pending.wanted = Some(pending.issued);
        pending.answer = None;
        pending.issued
    }

    /// The request could not be handed over.
    pub fn give_up(&self) {
        self.requests.pending().wanted = None;
    }

    /// The hook thread's answer, or `None` when it did not come within `limit`. The request is
    /// closed either way.
    pub fn wait(&self, limit: Duration) -> Option<Result<(), String>> {
        let deadline = Instant::now() + limit;
        let mut pending = self.requests.pending();
        loop {
            // An answer that made it is taken even at the last moment: its hook is recorded.
            if let Some(answer) = pending.answer.take() {
                pending.wanted = None;
                return Some(answer);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                pending.wanted = None;
                return None;
            }
            pending = self.requests.answered.wait_timeout(pending, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed() -> (Beats, Guard) {
        let b = Beats::default();
        b.arm(0);
        (b, Guard::default())
    }

    #[test]
    fn idle_hook_is_probed_and_a_seen_probe_clears() {
        let (b, mut g) = armed();
        b.pump.store(1990, Relaxed);
        assert_eq!(g.check(&b, 1999), Verdict::Healthy);
        assert_eq!(g.check(&b, 2000), Verdict::SendProbe);
        b.pump.store(2100, Relaxed);
        b.hook.store(2100, Relaxed); // the callback saw the probe
        assert_eq!(g.check(&b, 2200), Verdict::Healthy);
        assert_eq!(g.check(&b, 2300), Verdict::Healthy);
    }

    #[test]
    fn an_unseen_probe_means_the_hook_was_removed() {
        let (b, mut g) = armed();
        for t in (0..=2000).step_by(100) {
            b.pump.store(t, Relaxed);
            let v = g.check(&b, t);
            assert_eq!(v, if t == 2000 { Verdict::SendProbe } else { Verdict::Healthy });
        }
        b.pump.store(2400, Relaxed);
        assert_eq!(g.check(&b, 2400), Verdict::Healthy);
        b.pump.store(2500, Relaxed);
        assert_eq!(g.check(&b, 2500), Verdict::HookRemoved);
    }

    #[test]
    fn typing_keeps_the_hook_from_being_probed() {
        let (b, mut g) = armed();
        for t in (100..10_000).step_by(100) {
            b.pump.store(t, Relaxed);
            b.hook.store(t, Relaxed);
            assert_eq!(g.check(&b, t), Verdict::Healthy);
        }
    }

    #[test]
    fn a_silent_message_loop_is_a_stall() {
        let (b, mut g) = armed();
        assert_eq!(g.check(&b, 999), Verdict::Healthy);
        assert_eq!(g.check(&b, 1000), Verdict::HookThreadStalled);
        b.pump.store(1000, Relaxed);
        b.hook.store(1000, Relaxed);
        assert_eq!(g.check(&b, 1100), Verdict::Healthy);
    }

    #[test]
    fn the_watchdog_sleeps_while_no_hook_is_installed_and_wakes_when_one_is() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;
        let b = Arc::new(Beats::default());
        let (tx, rx) = mpsc::channel();
        let waiter = {
            let b = b.clone();
            std::thread::spawn(move || {
                b.wait_armed();
                tx.send(()).unwrap();
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "must block while disarmed");
        b.arm(5);
        rx.recv_timeout(Duration::from_secs(5)).expect("arming wakes the watchdog");
        waiter.join().unwrap();
        b.wait_armed(); // armed: returns at once
        b.disarm();
        assert!(!b.active.load(Relaxed));
    }

    #[test]
    fn a_hook_that_starts_in_time_is_recorded_and_the_asker_is_told() {
        use std::sync::Arc;
        let requests = Arc::new(InstallRequests::default());
        let recorded = Arc::new(AtomicBool::new(false));
        let turn = requests.turn();
        let id = turn.open();
        let hook_thread = {
            let (requests, recorded) = (requests.clone(), recorded.clone());
            std::thread::spawn(move || {
                assert!(requests.wanted(id));
                requests.finish(id, Ok(()), || recorded.store(true, Relaxed))
            })
        };
        assert_eq!(turn.wait(Duration::from_secs(5)), Some(Ok(())));
        assert!(hook_thread.join().unwrap());
        assert!(recorded.load(Relaxed));
    }

    /// The asker timed out, Windows then finished starting the hook, and the next asker found
    /// that hook recorded: it was told "running" just before the hook thread took it down.
    #[test]
    fn a_hook_that_starts_after_the_asker_gave_up_is_never_recorded() {
        let requests = InstallRequests::default();
        let mut recorded = false;
        let id = {
            let turn = requests.turn();
            let id = turn.open();
            assert_eq!(turn.wait(Duration::from_millis(20)), None);
            id
        };
        assert!(!requests.wanted(id));
        assert!(!requests.finish(id, Ok(()), || recorded = true), "the hook thread is told to take the hook down");
        assert!(!recorded);
        // The next asker is not handed the old request's hook either.
        let turn = requests.turn();
        let next = turn.open();
        assert_ne!(next, id);
        assert!(!requests.finish(id, Ok(()), || recorded = true));
        assert!(!recorded);
        assert!(requests.finish(next, Ok(()), || recorded = true));
        assert!(recorded);
        assert_eq!(turn.wait(Duration::from_millis(20)), Some(Ok(())));
    }

    #[test]
    fn a_hook_that_fails_to_start_reaches_the_asker_and_records_nothing() {
        let requests = InstallRequests::default();
        let turn = requests.turn();
        let id = turn.open();
        let mut recorded = false;
        assert!(requests.finish(id, Err("no hook".into()), || recorded = true));
        assert!(!recorded);
        assert_eq!(turn.wait(Duration::from_secs(1)), Some(Err("no hook".into())));
        // Closed: a second answer to the same request has nobody to go to.
        assert!(!requests.finish(id, Ok(()), || recorded = true));
        assert!(!recorded);
        // A request that could not be handed over is closed as well.
        let id = turn.open();
        turn.give_up();
        assert!(!requests.wanted(id));
    }

    #[test]
    fn askers_take_turns() {
        use std::sync::{mpsc, Arc};
        let requests = Arc::new(InstallRequests::default());
        let turn = requests.turn();
        let (tx, rx) = mpsc::channel();
        let other = {
            let requests = requests.clone();
            std::thread::spawn(move || {
                let _turn = requests.turn();
                tx.send(()).unwrap();
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "the second asker waits");
        drop(turn);
        rx.recv_timeout(Duration::from_secs(5)).expect("and goes once the first is done");
        other.join().unwrap();
    }

    #[test]
    fn a_disarmed_hook_is_never_judged() {
        let (b, mut g) = armed();
        b.disarm();
        assert_eq!(g.check(&b, 60_000), Verdict::Healthy);
        b.arm(60_000);
        assert_eq!(g.check(&b, 60_050), Verdict::Healthy);
    }
}
