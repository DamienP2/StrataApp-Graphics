//! Thread priorities for the playout. The channel clock, the render threads
//! and the output threads ask the system to run them ahead of ordinary work:
//! a clock tick or a frame that waits behind a backup, a browser or a
//! compile is a frame shown twice on air.
//!
//! - macOS: the "user interactive" class (no timer coalescing, performance
//!   cores), the class of the frontmost app's interface.
//! - Linux: a real-time slot (`SCHED_FIFO`) when the service may have one
//!   (root, CAP_SYS_NICE), at the priority the Core gives its plugins
//!   (`STRATA_RT_PRIORITY`): the threads that keep the pace (the clock, the
//!   outputs writing to MXL) at that priority (the clock alone at 10
//!   without it), the render threads and the keying over a live source one
//!   below, so that the pace always comes first. Refused: they stay as they
//!   are, said once in the log.
//!   A real-time thread that computes a second without a wait has the Core
//!   stop the app (`RLIMIT_RTTIME`): a render thread at work for
//!   [`BUSY_LIMIT`] without one (frames heavier than the machine can draw
//!   at the channel's rate, a huge picture) is put back at the service's
//!   priority by the clock ([`Watch`]) until it waits again.
//!   Off by default: busy render threads in real time take the CPU from
//!   the senders that are not (MTL in a VM drops the late frames).
//!   `STRATA_GRAPHICS_RT_RENDER=1` puts them in real time.
//!   What competes with the frames is ranked below ordinary work
//!   ([`lower`]): the people found by the AI, the conversion of the live
//!   inputs, their previews.
//! - Windows: higher thread priorities (time-critical for the clock).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// What a thread does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Work {
    Clock,
    Render,
    Output,
}

/// How long a render thread may work in real time without a wait before
/// the clock puts it back at the service's priority (the Core stops the
/// app at a second).
pub const BUSY_LIMIT: Duration = Duration::from_millis(250);

/// A wait for work shorter than this was no sleep (the work came first).
const SLEPT: Duration = Duration::from_micros(100);

/// The real-time priority of `work` (None: it keeps the service's), from
/// the one the Core gives and whether rendering may have one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn priority_of(work: Work, given: Option<i32>, render: bool) -> Option<i32> {
    match work {
        Work::Clock => Some(given.unwrap_or(10)),
        Work::Output => given,
        Work::Render => given.filter(|_| render).map(|p| (p - 1).max(1)),
    }
}

/// Whether the render threads may run in real time (`STRATA_GRAPHICS_RT_RENDER`, off unless "1"):
/// busy render threads in real time take the CPU from the senders that are not (MTL in a VM).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn render_rt(v: Option<&str>) -> bool {
    matches!(v.map(str::trim), Some("1" | "on" | "true" | "yes"))
}

/// Raises the priority of the calling thread (best effort); whether it
/// runs in real time now. What happened is said once in the log per kind
/// of work.
pub fn prioritize(work: Work) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = work;
        // SAFETY: sets the QoS class of the calling thread only.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        static SAID: [AtomicBool; 3] = [
            AtomicBool::new(false),
            AtomicBool::new(false),
            AtomicBool::new(false),
        ];
        let given = rt_priority(std::env::var("STRATA_RT_PRIORITY").ok().as_deref());
        let render = render_rt(std::env::var("STRATA_GRAPHICS_RT_RENDER").ok().as_deref());
        let said = &SAID[work as usize];
        let Some(p) = priority_of(work, given, render) else {
            if work == Work::Render && !said.swap(true, Ordering::Relaxed) {
                tracing::info!(
                    "render threads at the service's priority (no real-time priority given)"
                );
            }
            return false;
        };
        // SAFETY: a plain C struct (musl's has more fields than glibc's),
        // then the calling thread's own scheduling; fails without the right.
        let err = unsafe {
            let mut param: libc::sched_param = std::mem::zeroed();
            param.sched_priority = p;
            libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param)
        };
        if !said.swap(true, Ordering::Relaxed) {
            match err {
                0 => tracing::info!(?work, priority = p, "threads in real time (SCHED_FIFO)"),
                e => tracing::info!(
                    ?work,
                    priority = p,
                    "real-time priority refused ({}): threads at the service's priority",
                    std::io::Error::from_raw_os_error(e)
                ),
            }
        }
        err == 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = work;
        false
    }
}

/// A render thread watched by the clock: in real time, it must not work
/// long without a wait (see the module).
pub struct Watch {
    /// When it began working without a wait, ms since `EPOCH`, plus one (0: not at work).
    busy_since: AtomicU64,
    /// Waiting for work now (asleep, or about to be).
    idle: AtomicBool,
    /// In real time now.
    rt: AtomicBool,
    /// Put back at the service's priority by the clock.
    demoted: AtomicBool,
    #[cfg(target_os = "linux")]
    thread: std::sync::OnceLock<libc::pthread_t>,
    /// Times it was put back (measures).
    pub demotions: AtomicU64,
}

fn since_epoch() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

impl Default for Watch {
    fn default() -> Self {
        Self::new()
    }
}

impl Watch {
    pub fn new() -> Watch {
        Watch {
            busy_since: AtomicU64::new(0),
            idle: AtomicBool::new(false),
            rt: AtomicBool::new(false),
            demoted: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            thread: std::sync::OnceLock::new(),
            demotions: AtomicU64::new(0),
        }
    }

    /// The calling render thread starts: prioritized, and watched from now on.
    pub fn start(&self) {
        #[cfg(target_os = "linux")]
        // SAFETY: the id of the calling thread.
        let _ = self.thread.set(unsafe { libc::pthread_self() });
        self.rt.store(prioritize(Work::Render), Ordering::Relaxed);
    }

    /// The thread is about to wait for work.
    pub fn waiting(&self) {
        self.idle.store(true, Ordering::Relaxed);
    }

    /// The thread has work, got after `waited` (zero: it was at hand). A
    /// wait the thread really slept through starts its time at work again
    /// (what the system counts: time on the processor without a blocking
    /// call), and puts it back in real time if the clock had taken it out;
    /// work that came before it could sleep does not.
    pub fn working(&self, waited: Duration) {
        if waited >= SLEPT {
            self.busy_since.store(0, Ordering::Relaxed);
            if self.demoted.swap(false, Ordering::Relaxed) {
                self.rt.store(prioritize(Work::Render), Ordering::Relaxed);
            }
        }
        if self.busy_since.load(Ordering::Relaxed) == 0 {
            self.busy_since.store(since_epoch() + 1, Ordering::Relaxed);
        }
        self.idle.store(false, Ordering::Relaxed);
    }

    /// How long it has worked without a wait.
    fn busy(&self) -> Duration {
        match self.busy_since.load(Ordering::Relaxed) {
            0 => Duration::ZERO,
            t => Duration::from_millis((since_epoch() + 1).saturating_sub(t)),
        }
    }

    /// From the clock, each tick: a thread in real time at work for longer
    /// than `limit` without a wait goes back to the service's priority
    /// (until it waits again). Whether it was put back now.
    pub fn check(&self, limit: Duration) -> bool {
        if !self.rt.load(Ordering::Relaxed)
            || self.idle.load(Ordering::Relaxed)
            || self.busy() <= limit
            || self.demoted.swap(true, Ordering::Relaxed)
        {
            return false;
        }
        self.rt.store(false, Ordering::Relaxed);
        self.demotions.fetch_add(1, Ordering::Relaxed);
        #[cfg(target_os = "linux")]
        if let Some(t) = self.thread.get() {
            // SAFETY: the scheduling of a thread of this process, alive: it
            // is at work (a render thread ends only from a wait).
            unsafe {
                let param: libc::sched_param = std::mem::zeroed();
                libc::pthread_setschedparam(*t, libc::SCHED_OTHER, &param);
            }
        }
        true
    }
}

/// Ranks the calling thread below ordinary work, by `nice` (1 to 19; best
/// effort): what competes with the frames for the processors without being
/// on air to the frame (the people found by the AI, the conversion of the
/// live inputs, their previews).
pub fn lower(nice: i32) {
    #[cfg(target_os = "linux")]
    // SAFETY: the niceness of the calling thread only (on Linux, `who` 0
    // with PRIO_PROCESS is the calling thread).
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, nice.clamp(0, 19));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = nice;
}

/// Runs `f` ranked below ordinary work by `nice`, on a thread that does
/// other work after (a blocking task): its rank is put back when allowed.
pub fn lowered<R>(nice: i32, f: impl FnOnce() -> R) -> R {
    lower(nice);
    let r = f();
    lower(0);
    r
}

/// Lowers the calling thread below ordinary work (best effort): what may
/// wait as long as it takes (graphics drawn ahead of their take).
pub fn background() {
    #[cfg(target_os = "linux")]
    // SAFETY: the niceness of the calling thread only (on Linux, `who` 0
    // with PRIO_PROCESS is the calling thread).
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
    #[cfg(target_os = "macos")]
    // SAFETY: sets the QoS class of the calling thread only.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// The real-time priority the Core gives (`STRATA_RT_PRIORITY`, 1 to 99).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rt_priority(v: Option<&str>) -> Option<i32> {
    v?.trim()
        .parse::<i32>()
        .ok()
        .filter(|p| (1..=99).contains(p))
}

#[cfg(test)]
mod tests {
    /// The pace first: the clock and the outputs at the Core's priority,
    /// rendering one below, and only when the Core gives one.
    #[test]
    fn rendering_runs_just_under_the_pace() {
        use super::{priority_of as p, render_rt, Work::*};
        assert_eq!(
            (
                p(Clock, Some(5), true),
                p(Output, Some(5), true),
                p(Render, Some(5), true)
            ),
            (Some(5), Some(5), Some(4))
        );
        assert_eq!(p(Render, Some(1), true), Some(1));
        // Without the Core's: the clock alone.
        assert_eq!(
            (
                p(Clock, None, true),
                p(Output, None, true),
                p(Render, None, true)
            ),
            (Some(10), None, None)
        );
        // Rendering kept out of real time.
        assert_eq!(p(Render, Some(5), false), None);
        assert!(
            !render_rt(None)
                && render_rt(Some("1"))
                && render_rt(Some(" on "))
                && !render_rt(Some("0"))
                && !render_rt(Some(" off "))
        );
    }

    /// A render thread in real time at work too long without a wait is
    /// put back by the clock, once, and is in real time again after its
    /// next wait.
    #[test]
    fn a_render_thread_at_work_too_long_is_put_back() {
        use super::Watch;
        use std::sync::atomic::Ordering;
        use std::time::Duration;
        let w = Watch::new();
        // Not in real time: never put back.
        w.working(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(30));
        assert!(!w.check(Duration::from_millis(10)));
        // In real time.
        w.rt.store(true, Ordering::Relaxed);
        assert!(!w.check(Duration::from_millis(500)));
        assert!(w.check(Duration::from_millis(10)));
        assert!(!w.check(Duration::from_millis(10)), "once");
        assert_eq!(w.demotions.load(Ordering::Relaxed), 1);
        // Working on, the next job at hand (or come before it could
        // sleep): the time counts from the first job.
        w.working(Duration::ZERO);
        w.waiting();
        w.working(Duration::from_micros(5));
        assert!(w.busy() >= Duration::from_millis(30));
        assert!(w.demoted.load(Ordering::Relaxed));
        // Asleep waiting for work: not at work, whatever the time.
        w.rt.store(true, Ordering::Relaxed);
        w.demoted.store(false, Ordering::Relaxed);
        w.waiting();
        assert!(!w.check(Duration::from_millis(10)));
        // It slept: its time at work starts again, in real time again
        // (asked for; this machine may refuse).
        w.demoted.store(true, Ordering::Relaxed);
        w.working(Duration::from_millis(3));
        assert!(w.busy() < Duration::from_millis(10));
        assert!(!w.demoted.load(Ordering::Relaxed));
    }

    #[test]
    fn the_cores_priority_is_taken_when_sound() {
        use super::rt_priority as p;
        assert_eq!(p(Some("5")), Some(5));
        assert_eq!(p(Some(" 5\n")), Some(5));
        assert_eq!(p(None), None);
        assert_eq!(p(Some("0")), None);
        assert_eq!(p(Some("120")), None);
        assert_eq!(p(Some("high")), None);
    }
}
