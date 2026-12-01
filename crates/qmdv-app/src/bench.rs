//! Process memory (RSS) measurement.
//!
//! This is the *only* place OS-specific APIs may be used (see AGENTS.md).
//! Every function returns the current process's resident set size in bytes, or
//! `0` when the platform is unsupported (reported as "N/A").

/// Current process resident set size (RSS) in bytes.
///
/// Returns `0` (i.e. "N/A") on platforms without a built-in implementation.
pub fn process_rss_bytes() -> u64 {
    platform_rss()
}

#[cfg(windows)]
fn platform_rss() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb);
        if ok != 0 {
            counters.WorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(target_os = "linux")]
fn platform_rss() -> u64 {
    let content = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .unwrap_or(0);
            return kb * 1024;
        }
    }
    0
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_rss() -> u64 {
    0
}
