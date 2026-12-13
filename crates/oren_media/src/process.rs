//! Process memory counters from the operating system.

/// Resident and privately committed process memory, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Working set including the client renderer and its embedded worker.
    pub resident_bytes: usize,
    /// Peak working set returned by Windows, not a sampled estimate.
    pub peak_resident_bytes: usize,
    /// Current private commit reported by Windows as PrivateUsage.
    pub private_bytes: usize,
}

/// Report the current game's process footprint when supported by this platform.
#[cfg(windows)]
pub fn process_memory() -> Option<ProcessMemory> {
    use windows::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: Windows selects the extended layout by size. Its C prefix is
    // PROCESS_MEMORY_COUNTERS, and the exclusive pointer covers the complete
    // initialized extended value for the lifetime of the call.
    let ok =
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size) };
    ok.as_bool().then_some(ProcessMemory {
        resident_bytes: counters.WorkingSetSize,
        peak_resident_bytes: counters.PeakWorkingSetSize,
        private_bytes: counters.PrivateUsage,
    })
}

/// Report the current game's process footprint when supported by this platform.
#[cfg(not(windows))]
pub fn process_memory() -> Option<ProcessMemory> {
    None
}
