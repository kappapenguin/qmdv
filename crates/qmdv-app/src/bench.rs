//! Process memory measurement (RSS / private bytes).
//!
//! This is the *only* place OS-specific APIs may be used (see AGENTS.md).
//! Every function returns the current process's memory in bytes, or `0` when
//! the platform is unsupported (reported as "N/A").

/// A process memory snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// Resident set size (working set) in bytes.
    pub working_set: u64,
    /// Private (non-shared) committed bytes, when the platform exposes it.
    pub private_bytes: u64,
}

impl MemoryUsage {
    /// `true` when no memory information could be read.
    pub fn is_empty(&self) -> bool {
        self.working_set == 0 && self.private_bytes == 0
    }
}

/// Current process memory snapshot (working set + private bytes).
pub fn process_memory_usage() -> MemoryUsage {
    platform_memory_usage()
}

#[cfg(windows)]
fn platform_memory_usage() -> MemoryUsage {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        );
        if ok == 0 {
            return MemoryUsage::default();
        }
        MemoryUsage {
            working_set: counters.WorkingSetSize as u64,
            private_bytes: counters.PrivateUsage as u64,
        }
    }
}

#[cfg(target_os = "linux")]
fn platform_memory_usage() -> MemoryUsage {
    let content = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mut usage = MemoryUsage::default();
    for line in content.lines() {
        let (key, rest) = match line.split_once(':') {
            Some(parts) => parts,
            None => continue,
        };
        let kb: u64 = rest
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .unwrap_or(0);
        match key {
            "VmRSS" => usage.working_set = kb * 1024,
            // Anonymous resident memory is the closest Linux analogue of
            // Windows' private committed bytes.
            "RssAnon" => usage.private_bytes = kb * 1024,
            _ => {}
        }
    }
    usage
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_memory_usage() -> MemoryUsage {
    MemoryUsage::default()
}
