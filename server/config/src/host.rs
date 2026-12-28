//! Facts about this machine that defaults depend on.

use crate::limits::{AUTO_FALLBACK_MB, AUTO_PERCENT, HOT_MEMORY_MIN_MB};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Host {
    /// Total RAM in MB; 0 when it cannot be read.
    pub total_ram_mb: u64,
}

impl Host {
    pub fn detect() -> Host {
        use sysinfo::{MemoryRefreshKind, RefreshKind, System};

        let sys = System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        Host {
            total_ram_mb: sys.total_memory() / (1024 * 1024),
        }
    }

    /// `hot_memory_mb = "auto"`: 40% of RAM, at least the minimum, or the
    /// fallback when RAM size is unknown.
    pub fn auto_hot_memory_mb(&self) -> u64 {
        if self.total_ram_mb == 0 {
            return AUTO_FALLBACK_MB;
        }
        (self.total_ram_mb.saturating_mul(AUTO_PERCENT) / 100).max(HOT_MEMORY_MIN_MB)
    }
}
