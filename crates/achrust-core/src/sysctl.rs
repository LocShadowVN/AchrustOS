//! Hardware-aware kernel sysctl, zram, I/O scheduler, and CPU/sched_ext profile generator.

use serde::{Deserialize, Serialize};

use crate::hardware::HardwareProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerformanceProfile {
    Balanced,
    Gaming,
    Performance,
    PowerSaver,
}

impl PerformanceProfile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Gaming => "gaming",
            Self::Performance => "performance",
            Self::PowerSaver => "powersaver",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "balanced" => Some(Self::Balanced),
            "gaming" => Some(Self::Gaming),
            "performance" | "perf" => Some(Self::Performance),
            "powersaver" | "power-saver" | "battery" => Some(Self::PowerSaver),
            _ => None,
        }
    }

    pub fn cpu_governor(&self) -> &'static str {
        match self {
            Self::Performance | Self::Gaming => "performance",
            Self::Balanced | Self::PowerSaver => "powersave",
        }
    }

    pub fn energy_performance_preference(&self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Gaming => "balance_performance",
            Self::Balanced => "balance_power",
            Self::PowerSaver => "power",
        }
    }

    /// Maps each profile to an appropriate Rust `sched_ext` userspace scheduler & flags.
    pub fn scx_scheduler_cmd(&self, hw: &HardwareProfile) -> (&'static str, Vec<&'static str>) {
        match self {
            Self::Gaming => ("scx_lavd", vec!["--performance"]),
            Self::Performance => {
                if hw.cpu_cores >= 16 {
                    ("scx_rusty", vec![])
                } else {
                    ("scx_bpfland", vec!["-s", "2000"])
                }
            }
            Self::Balanced => (hw.recommended_scx_scheduler(), vec![]),
            Self::PowerSaver => ("scx_lavd", vec!["--powersave"]),
        }
    }
}

/// Generates `/etc/sysctl.d/99-achrust.conf` tuned for desktop latency, Btrfs/zram, and hardening.
pub fn generate_sysctl_config(profile: PerformanceProfile, hw: &HardwareProfile) -> String {
    let swappiness = match profile {
        PerformanceProfile::Gaming | PerformanceProfile::Performance => 100, // zram preferred over page cache eviction
        PerformanceProfile::Balanced => 120,
        PerformanceProfile::PowerSaver => 150,
    };
    let dirty_bg_bytes: u64 = if hw.total_ram_mib >= 16384 {
        134_217_728 // 128 MiB
    } else {
        67_108_864 // 64 MiB
    };
    let dirty_bytes = dirty_bg_bytes * 2;
    let nmi_watchdog = 0;

    format!(
        "# AchrustOS Hardware & Hardening sysctl profile ({})\n\
vm.swappiness = {swappiness}\n\
vm.vfs_cache_pressure = 50\n\
vm.dirty_background_bytes = {dirty_bg_bytes}\n\
vm.dirty_bytes = {dirty_bytes}\n\
vm.max_map_count = 2147483642\n\
vm.page-cluster = 0\n\
kernel.nmi_watchdog = {nmi_watchdog}\n\
kernel.split_lock_mitigate = 0\n\
kernel.unprivileged_bpf_disabled = 1\n\
kernel.kptr_restrict = 2\n\
kernel.dmesg_restrict = 1\n\
net.core.default_qdisc = fq\n\
net.ipv4.tcp_congestion_control = bbr\n\
net.ipv4.tcp_fastopen = 3\n",
        profile.as_str()
    )
}

/// Generates `/etc/systemd/zram-generator.conf` using zstd compression sized to detected RAM.
pub fn generate_zram_config(hw: &HardwareProfile) -> String {
    let size_mib = hw.recommended_zram_mib();
    format!(
        "# AchrustOS zram configuration (detected RAM: {} MiB)\n\
[zram0]\n\
zram-size = {size_mib}\n\
compression-algorithm = zstd\n\
swap-priority = 100\n\
fs-type = swap\n",
        hw.total_ram_mib
    )
}

/// Generates `/etc/udev/rules.d/60-achrust-ioschedulers.rules` optimizing NVMe, SATA SSD, and HDD queues.
pub fn generate_io_scheduler_udev_rules() -> &'static str {
    "# AchrustOS automatic I/O scheduler selection\n\
ACTION==\"add|change\", KERNEL==\"nvme[0-9]n[0-9]\", ATTR{queue/scheduler}=\"none\"\n\
ACTION==\"add|change\", KERNEL==\"sd[a-z]|vd[a-z]\", ATTR{queue/rotational}==\"0\", ATTR{queue/scheduler}=\"mq-deadline\"\n\
ACTION==\"add|change\", KERNEL==\"sd[a-z]\", ATTR{queue/rotational}==\"1\", ATTR{queue/scheduler}=\"bfq\"\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{CpuVendor, IsaLevel};

    #[test]
    fn generates_tuned_sysctl_and_zram() {
        let hw = HardwareProfile {
            cpu_model: "Test".into(),
            cpu_vendor: CpuVendor::Amd,
            cpu_cores: 8,
            isa_level: IsaLevel::X86_64V3,
            gpus: vec![],
            total_ram_mib: 16384,
            has_battery: true,
            storage_devices: vec![],
        };
        let sysctl = generate_sysctl_config(PerformanceProfile::Gaming, &hw);
        assert!(sysctl.contains("vm.max_map_count = 2147483642"));
        assert!(sysctl.contains("tcp_congestion_control = bbr"));
        let zram = generate_zram_config(&hw);
        assert!(zram.contains("zram-size = 8192"));
        assert!(zram.contains("compression-algorithm = zstd"));
        assert_eq!(
            PerformanceProfile::Gaming.scx_scheduler_cmd(&hw).0,
            "scx_lavd"
        );
    }
}
