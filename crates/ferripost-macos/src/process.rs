//! How much processor time and memory this app uses, and how much it leaves
//! to others.

use std::time::Duration;

/// The processor time that all threads used since the app started. `None`
/// where this is unknown.
pub fn cpu_time() -> Option<Duration> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `usage` is a valid place for one `rusage`, which consists of
    // plain numbers, so the zeroed value is valid as well.
    #[allow(unsafe_code)]
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    let duration = |time: libc::timeval| {
        let seconds = u64::try_from(time.tv_sec).ok()?;
        let micros = u64::try_from(time.tv_usec).ok()?;
        Some(Duration::from_secs(seconds) + Duration::from_micros(micros))
    };
    Some(duration(usage.ru_utime)? + duration(usage.ru_stime)?)
}

/// The memory in bytes that the app occupies right now. `None` where this is
/// unknown.
pub fn memory() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
        let size = libc::c_int::try_from(size_of::<libc::proc_taskinfo>()).ok()?;
        let own = libc::pid_t::try_from(std::process::id()).ok()?;
        // SAFETY: `info` has room for `size` bytes and consists of plain
        // numbers. It is only read if the call filled all of it.
        #[allow(unsafe_code)]
        let info = unsafe {
            let filled = libc::proc_pidinfo(
                own,
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            );
            if filled != size {
                return None;
            }
            info.assume_init()
        };
        Some(info.pti_resident_size)
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?;
        let kib: u64 = line.trim().trim_end_matches("kB").trim().parse().ok()?;
        Some(kib * 1024)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// Lets everything else on the computer go first: this process gets the slow
/// cores and waits for the disk behind others.
pub fn step_back() {
    #[cfg(target_os = "macos")]
    let (which, priority) = (libc::PRIO_DARWIN_PROCESS, libc::PRIO_DARWIN_BG);
    #[cfg(not(target_os = "macos"))]
    let (which, priority) = (libc::PRIO_PROCESS, 19);
    // SAFETY: the call takes plain numbers. 0 stands for this process. If it
    // fails, the process only keeps its priority.
    #[allow(unsafe_code)]
    unsafe {
        libc::setpriority(which, 0, priority);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_uses_some_memory_and_processor_time() {
        let before = cpu_time().expect("processor time");
        let mut sum = 0_u64;
        while cpu_time().expect("processor time") < before + Duration::from_millis(20) {
            sum = std::hint::black_box(sum.wrapping_add(1));
        }
        let used = memory().expect("memory");
        assert!((1 << 20..1 << 40).contains(&used), "{used} bytes");
    }
}
