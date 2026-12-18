//! Thread priorities for the playout. The channel clock, the render threads
//! and the output threads ask the system to run them ahead of ordinary work:
//! a clock tick or a frame that waits behind a backup, a browser or a
//! compile is a frame shown twice on air.
//!
//! - macOS: the "user interactive" class (no timer coalescing, performance
//!   cores), the class of the frontmost app's interface.
//! - Linux: the threads that keep the pace (the clock, the outputs writing
//!   to MXL) get a real-time slot when the service may have one (root,
//!   CAP_SYS_NICE): at the priority the Core gives its plugins
//!   (`STRATA_RT_PRIORITY`), else the clock alone at 10. Rendering keeps
//!   the service's priority (a thread computing for a second without a
//!   wait would have the Core restart the app).
//! - Windows: higher thread priorities (time-critical for the clock).

/// What a thread does.
#[derive(Clone, Copy)]
pub enum Work {
    Clock,
    Render,
    Output,
}

/// Raises the priority of the calling thread (best effort: refused quietly).
pub fn prioritize(work: Work) {
    #[cfg(target_os = "macos")]
    {
        let _ = work;
        // SAFETY: sets the QoS class of the calling thread only.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let given = rt_priority(std::env::var("STRATA_RT_PRIORITY").ok().as_deref());
        let priority = match work {
            Work::Clock => Some(given.unwrap_or(10)),
            Work::Output => given,
            Work::Render => None,
        };
        if let Some(p) = priority {
            // SAFETY: a plain C struct (musl's has more fields than glibc's),
            // then the calling thread's own scheduling; fails without the right.
            unsafe {
                let mut param: libc::sched_param = std::mem::zeroed();
                param.sched_priority = p;
                libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = work;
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
    v?.trim().parse::<i32>().ok().filter(|p| (1..=99).contains(p))
}

#[cfg(test)]
mod tests {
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
