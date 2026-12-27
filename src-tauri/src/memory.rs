//! Process/system memory readings and the cache-pressure policy.
//!
//! The overlay keeps warm full-screen buffers/caches for instant hotkey
//! reactivation. This module lets the runtime bound that memory: when the OS
//! reports high load / low free RAM or the process exceeds its soft working-set
//! target, derived caches are trimmed and idle warm buffers released.

use serde::Serialize;

/// Available physical memory below this floor counts as pressure even on a
/// lightly loaded large-RAM machine (other apps are about to swap).
const MIN_AVAILABLE_BYTES: u64 = 384 * 1024 * 1024;
/// System-wide physical load percentage that triggers pressure handling.
const PRESSURE_LOAD_PERCENT: u32 = 85;
/// Soft working-set target for the tray/idle process (warm 4K surfaces are
/// released above this budget when the overlay is inactive).
pub const SOFT_WORKING_SET_BYTES: u64 = 320 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MemoryStatus {
    pub load_percent: u32,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub working_set_bytes: u64,
}

impl MemoryStatus {
    /// Called when either the system is under pressure or this process is
    /// holding more than its soft working-set budget.
    pub fn should_trim(&self) -> bool {
        pressure_for(self.load_percent, self.available_bytes)
            || self.working_set_bytes > SOFT_WORKING_SET_BYTES
    }

    pub fn available_mb(&self) -> u64 {
        self.available_bytes / (1024 * 1024)
    }
}

/// Pure pressure predicate (unit-tested without touching the OS).
pub fn pressure_for(load_percent: u32, available_bytes: u64) -> bool {
    load_percent >= PRESSURE_LOAD_PERCENT || available_bytes < MIN_AVAILABLE_BYTES
}

/// Read current system + process memory counters. Never fails: missing APIs
/// or errors degrade to a zeroed reading (which never triggers trimming).
#[cfg(windows)]
pub fn memory_status() -> MemoryStatus {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::GetCurrentProcess;

    let mut out = MemoryStatus::default();
    unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            out.load_percent = ms.dwMemoryLoad;
            out.total_bytes = ms.ullTotalPhys;
            out.available_bytes = ms.ullAvailPhys;
        }
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            out.working_set_bytes = pmc.WorkingSetSize as u64;
        }
    }
    out
}

#[cfg(not(windows))]
pub fn memory_status() -> MemoryStatus {
    MemoryStatus::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_predicate_reacts_to_load_and_free_memory() {
        assert!(pressure_for(85, 4 * 1024 * 1024 * 1024));
        assert!(pressure_for(10, 100 * 1024 * 1024));
        assert!(!pressure_for(40, 2 * 1024 * 1024 * 1024));
        let status = MemoryStatus {
            load_percent: 20,
            total_bytes: 8 * 1024 * 1024 * 1024,
            available_bytes: 4 * 1024 * 1024 * 1024,
            working_set_bytes: SOFT_WORKING_SET_BYTES + 1,
        };
        assert!(status.should_trim(), "soft working-set budget exceeded");
        assert!(!MemoryStatus {
            working_set_bytes: 64 * 1024 * 1024,
            ..status
        }
        .should_trim());
    }

    #[test]
    fn status_reading_does_not_panic() {
        let s = memory_status();
        // Total RAM is non-zero on every supported Windows host.
        if cfg!(windows) {
            assert!(s.total_bytes > 0);
            assert!(s.working_set_bytes > 0);
        }
        let _ = s.available_mb();
    }
}
