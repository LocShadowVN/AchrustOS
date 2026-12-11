//! Pure-Rust hardware introspection via `/proc` and `/sys`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CpuVendor {
    Amd,
    Intel,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IsaLevel {
    X86_64V1,
    X86_64V2,
    X86_64V3,
    X86_64V4,
    Other,
}

impl IsaLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::X86_64V1 => "x86-64-v1",
            Self::X86_64V2 => "x86-64-v2",
            Self::X86_64V3 => "x86-64-v3",
            Self::X86_64V4 => "x86-64-v4",
            Self::Other => "generic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GpuVendor {
    Amd,
    Intel,
    Nvidia,
    Virtio,
    Unknown,
}

impl GpuVendor {
    pub fn from_pci_vendor(hex: &str) -> Self {
        match hex.trim().to_ascii_lowercase().as_str() {
            "0x1002" => Self::Amd,
            "0x8086" => Self::Intel,
            "0x10de" => Self::Nvidia,
            "0x1af4" | "0x1234" | "0x1b36" => Self::Virtio,
            _ => Self::Unknown,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Amd => "AMD Radeon",
            Self::Intel => "Intel Graphics",
            Self::Nvidia => "NVIDIA GeForce/RTX",
            Self::Virtio => "VirtIO / Virtual GPU",
            Self::Unknown => "Unknown GPU",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageDevice {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub rotational: bool,
    pub is_nvme: bool,
}

impl StorageDevice {
    pub fn size_gib(&self) -> f64 {
        self.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn kind_label(&self) -> &'static str {
        if self.is_nvme {
            "NVMe SSD"
        } else if !self.rotational {
            "SATA/VirtIO SSD"
        } else {
            "HDD (Rotational)"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub cpu_model: String,
    pub cpu_vendor: CpuVendor,
    pub cpu_cores: usize,
    pub isa_level: IsaLevel,
    pub gpus: Vec<GpuVendor>,
    pub total_ram_mib: u64,
    pub has_battery: bool,
    pub storage_devices: Vec<StorageDevice>,
}

impl HardwareProfile {
    /// Probes the live Linux host via `/proc` and `/sys`.
    pub fn detect() -> Self {
        let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let (cpu_model, cpu_vendor, cpu_cores, isa_level) = parse_cpuinfo(&cpuinfo);
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let total_ram_mib = parse_meminfo_total_mib(&meminfo);
        let gpus = detect_gpus(Path::new("/sys/class/drm"));
        let has_battery = detect_battery(Path::new("/sys/class/power_supply"));
        let storage_devices = detect_storage_devices(Path::new("/sys/block"));

        Self {
            cpu_model,
            cpu_vendor,
            cpu_cores: cpu_cores.max(1),
            isa_level,
            gpus,
            total_ram_mib,
            has_battery,
            storage_devices,
        }
    }

    /// Returns the Arch Linux CPU microcode package matching this CPU.
    pub fn microcode_package(&self) -> Option<&'static str> {
        match self.cpu_vendor {
            CpuVendor::Amd => Some("amd-ucode"),
            CpuVendor::Intel => Some("intel-ucode"),
            CpuVendor::Unknown => None,
        }
    }

    /// Returns recommended Arch Linux GPU driver & Vulkan packages.
    pub fn gpu_packages(&self) -> Vec<&'static str> {
        let mut pkgs: Vec<&'static str> = Vec::new();
        let mut seen: HashSet<&'static str> = HashSet::new();
        let mut add = |p: &'static str| {
            if seen.insert(p) {
                pkgs.push(p);
            }
        };

        add("mesa");
        add("vulkan-icd-loader");

        for gpu in &self.gpus {
            match gpu {
                GpuVendor::Amd => {
                    add("vulkan-radeon");
                    add("libva-mesa-driver");
                    add("xf86-video-amdgpu");
                }
                GpuVendor::Intel => {
                    add("vulkan-intel");
                    add("intel-media-driver");
                }
                GpuVendor::Nvidia => {
                    add("nvidia-open-dkms");
                    add("nvidia-utils");
                    add("nvidia-settings");
                    add("egl-wayland");
                    add("libva-nvidia-driver");
                }
                GpuVendor::Virtio => {
                    add("vulkan-virtio");
                }
                GpuVendor::Unknown => {}
            }
        }
        if self.is_hybrid_gpu() {
            add("nvidia-prime");
            add("switcheroo-control");
        }
        pkgs
    }

    /// Returns whether an NVIDIA discrete GPU is present.
    pub fn has_nvidia(&self) -> bool {
        self.gpus.contains(&GpuVendor::Nvidia)
    }

    /// Returns whether this machine has dual/hybrid graphics (Intel or AMD iGPU + NVIDIA dGPU).
    pub fn is_hybrid_gpu(&self) -> bool {
        self.has_nvidia()
            && (self.gpus.contains(&GpuVendor::Intel) || self.gpus.contains(&GpuVendor::Amd))
    }

    /// Returns hardware-specific kernel command line parameters (NVIDIA Wayland KMS, AMD P-State).
    pub fn kernel_cmdline_extras(&self) -> Vec<&'static str> {
        let mut extras = Vec::new();
        if self.has_nvidia() {
            extras.push("nvidia_drm.modeset=1");
            extras.push("nvidia_drm.fbdev=1");
        }
        if self.cpu_vendor == CpuVendor::Amd {
            extras.push("amd_pstate=active");
        }
        extras
    }

    /// Calculates optimal zram capacity in MiB.
    pub fn recommended_zram_mib(&self) -> u64 {
        if self.total_ram_mib == 0 {
            return 4096;
        }
        if self.total_ram_mib <= 8192 {
            self.total_ram_mib
        } else if self.total_ram_mib <= 16384 {
            self.total_ram_mib / 2
        } else {
            16384
        }
    }

    /// Picks the ideal default Rust `sched_ext` scheduler for this machine.
    pub fn recommended_scx_scheduler(&self) -> &'static str {
        if self.has_battery {
            "scx_lavd"
        } else if self.cpu_cores >= 16 {
            "scx_rusty"
        } else {
            "scx_bpfland"
        }
    }

    /// Returns whether the machine appears to use SSD storage primarily.
    pub fn has_ssd(&self) -> bool {
        self.storage_devices.iter().any(|d| !d.rotational) || self.storage_devices.is_empty()
    }
}

pub fn parse_cpuinfo(content: &str) -> (String, CpuVendor, usize, IsaLevel) {
    let mut model = String::from("Unknown CPU");
    let mut vendor = CpuVendor::Unknown;
    let mut cores = 0usize;
    let mut flags_line = "";

    for line in content.lines() {
        if let Some((key, val)) = line.split_once(':') {
            let k = key.trim();
            let v = val.trim();
            match k {
                "processor" => cores += 1,
                "model name" if model == "Unknown CPU" => model = v.to_string(),
                "vendor_id" if vendor == CpuVendor::Unknown => {
                    vendor = match v {
                        "AuthenticAMD" => CpuVendor::Amd,
                        "GenuineIntel" => CpuVendor::Intel,
                        _ => CpuVendor::Unknown,
                    };
                }
                "flags" if flags_line.is_empty() => flags_line = v,
                _ => {}
            }
        }
    }

    let flags: HashSet<&str> = flags_line.split_whitespace().collect();
    let isa = classify_x86_64_isa(&flags);
    (model, vendor, cores.max(1), isa)
}

pub fn classify_x86_64_isa(flags: &HashSet<&str>) -> IsaLevel {
    if flags.is_empty() {
        return IsaLevel::Other;
    }
    let has = |f: &str| flags.contains(f);
    let v2 = has("cx16")
        && has("lahf_lm")
        && has("popcnt")
        && has("sse4_1")
        && has("sse4_2")
        && has("ssse3");
    let v3 = v2
        && has("avx")
        && has("avx2")
        && has("bmi1")
        && has("bmi2")
        && has("f16c")
        && has("fma")
        && has("movbe");
    let v4 = v3
        && has("avx512f")
        && has("avx512bw")
        && has("avx512cd")
        && has("avx512dq")
        && has("avx512vl");

    if v4 {
        IsaLevel::X86_64V4
    } else if v3 {
        IsaLevel::X86_64V3
    } else if v2 {
        IsaLevel::X86_64V2
    } else {
        IsaLevel::X86_64V1
    }
}

pub fn parse_meminfo_total_mib(content: &str) -> u64 {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            return kb / 1024;
        }
    }
    0
}

fn detect_gpus(drm_dir: &Path) -> Vec<GpuVendor> {
    let mut gpus = Vec::new();
    let Ok(entries) = fs::read_dir(drm_dir) else {
        return gpus;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let vendor_path = entry.path().join("device/vendor");
        if let Ok(raw) = fs::read_to_string(vendor_path) {
            let v = GpuVendor::from_pci_vendor(&raw);
            if !gpus.contains(&v) {
                gpus.push(v);
            }
        }
    }
    gpus
}

fn detect_battery(power_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(power_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let type_path = entry.path().join("type");
        if let Ok(raw) = fs::read_to_string(type_path)
            && raw.trim().eq_ignore_ascii_case("Battery")
        {
            return true;
        }
    }
    false
}

fn detect_storage_devices(block_dir: &Path) -> Vec<StorageDevice> {
    let mut devices = Vec::new();
    let Ok(entries) = fs::read_dir(block_dir) else {
        return devices;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("loop")
            || name.starts_with("ram")
            || name.starts_with("zram")
            || name.starts_with("sr")
            || name.starts_with("dm-")
        {
            continue;
        }
        let base = entry.path();
        let sectors = fs::read_to_string(base.join("size"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if sectors == 0 {
            continue;
        }
        let rotational = fs::read_to_string(base.join("queue/rotational"))
            .ok()
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        let is_nvme = name.starts_with("nvme");
        devices.push(StorageDevice {
            path: format!("/dev/{name}"),
            name,
            size_bytes: sectors * 512,
            rotational,
            is_nvme,
        });
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_x86_64_v3_and_v4() {
        let sample = "\
processor\t: 0
vendor_id\t: AuthenticAMD
model name\t: AMD Ryzen 7 7840U
flags\t\t: cx16 lahf_lm popcnt sse4_1 sse4_2 ssse3 avx avx2 bmi1 bmi2 f16c fma movbe avx512f avx512bw avx512cd avx512dq avx512vl
processor\t: 1
";
        let (model, vendor, cores, isa) = parse_cpuinfo(sample);
        assert_eq!(model, "AMD Ryzen 7 7840U");
        assert_eq!(vendor, CpuVendor::Amd);
        assert_eq!(cores, 2);
        assert_eq!(isa, IsaLevel::X86_64V4);
    }

    #[test]
    fn recommends_gpu_and_zram_correctly() {
        let profile = HardwareProfile {
            cpu_model: "AMD Ryzen 9".into(),
            cpu_vendor: CpuVendor::Amd,
            cpu_cores: 16,
            isa_level: IsaLevel::X86_64V3,
            gpus: vec![GpuVendor::Amd, GpuVendor::Nvidia],
            total_ram_mib: 32768,
            has_battery: false,
            storage_devices: vec![],
        };
        assert_eq!(profile.microcode_package(), Some("amd-ucode"));
        assert_eq!(profile.recommended_zram_mib(), 16384);
        assert_eq!(profile.recommended_scx_scheduler(), "scx_rusty");
        let pkgs = profile.gpu_packages();
        assert!(pkgs.contains(&"vulkan-radeon"));
        assert!(pkgs.contains(&"nvidia-open-dkms"));
        assert!(pkgs.contains(&"nvidia-prime"));
        assert!(pkgs.contains(&"switcheroo-control"));
        assert!(profile.is_hybrid_gpu());
        assert!(
            profile
                .kernel_cmdline_extras()
                .contains(&"nvidia_drm.modeset=1")
        );
    }
}
