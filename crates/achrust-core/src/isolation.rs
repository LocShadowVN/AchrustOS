//! Hybrid Rust Kernel Isolation auditor.
//!
//! Inspects both Ring 0 (Rust-for-Linux kernel support & `achrust_guard.ko`)
//! and Ring 3 offloaded subsystems (`sched_ext`, `ublk`, `eBPF LSM`, `sudo-rs`,
//! guarded `uutils-coreutils`) to quantify monolithic blast-radius mitigation.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolationLayer {
    pub id: String,
    pub name: String,
    pub ring: String,
    pub active: bool,
    pub weight: u8,
    pub detail: String,
    pub recommendation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolationReport {
    pub kernel_release: String,
    pub sched_ext_state: String,
    pub sched_ext_ops: Option<String>,
    pub layers: Vec<IsolationLayer>,
    pub score_percent: u8,
}

impl IsolationReport {
    /// Probes the running Linux kernel & userspace environment.
    pub fn probe() -> Self {
        let kernel_release = fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let rust_kernel = detect_config_rust(&kernel_release);
        let guard_telemetry = read_guard_miscdev_telemetry();
        let guard_loaded = Path::new("/sys/module/achrust_guard").exists()
            || Path::new("/dev/achrust_guard").exists();
        let (scx_state, scx_ops) = detect_sched_ext();
        let scx_active = scx_state == "enabled";
        let ublk_ready =
            Path::new("/dev/ublk-control").exists() || Path::new("/sys/module/ublk_drv").exists();
        let ublk_bin = Path::new("/usr/bin/achrust-ublk").exists()
            || Path::new("/usr/local/bin/achrust-ublk").exists();
        let bpf_lsm = fs::read_to_string("/sys/kernel/security/lsm")
            .map(|s| s.split(',').any(|m| m.trim() == "bpf"))
            .unwrap_or(false);
        let sudo_rs = Path::new("/usr/bin/sudo-rs").exists()
            || Path::new("/usr/lib/achrust/sudo-rs").exists();
        let uutils_guarded = Path::new("/usr/lib/achrust/uutils").exists()
            || Path::new("/usr/bin/uutils-coreutils").exists();

        let layers = vec![
            IsolationLayer {
                id: "rust-for-linux".into(),
                name: "Rust-for-Linux (CONFIG_RUST)".into(),
                ring: "Ring 0 (Safe Kernel)".into(),
                active: rust_kernel,
                weight: 20,
                detail: if rust_kernel {
                    "Kernel built with CONFIG_RUST=y memory-safe driver support".into()
                } else {
                    "CONFIG_RUST=y not detected in running kernel config".into()
                },
                recommendation: (!rust_kernel)
                    .then(|| "Boot into `linux-achrust` kernel with CONFIG_RUST=y enabled".into()),
            },
            IsolationLayer {
                id: "achrust-guard".into(),
                name: "achrust_guard Rust Kernel Module".into(),
                ring: "Ring 0 (Safe Module)".into(),
                active: guard_loaded,
                weight: 15,
                detail: if let Some(ref kv) = guard_telemetry {
                    format!("Active via /dev/achrust_guard ({kv})")
                } else if guard_loaded {
                    "Loaded at /sys/module/achrust_guard".into()
                } else {
                    "Module not loaded on current kernel".into()
                },
                recommendation: (!guard_loaded).then(|| {
                    "Build & load kernel/rust-modules/achrust_guard (`modprobe achrust_guard`)"
                        .into()
                }),
            },
            IsolationLayer {
                id: "sched-ext".into(),
                name: "sched_ext Rust CPU Scheduler".into(),
                ring: "Ring 3 (Crash-Isolated)".into(),
                active: scx_active,
                weight: 25,
                detail: match &scx_ops {
                    Some(ops) if scx_active => format!("Active userspace scheduler: {ops}"),
                    _ => format!("State: {scx_state} (using in-kernel EEVDF)"),
                },
                recommendation: (!scx_active).then(|| {
                    "Enable `achrust-scx.service` (scx_lavd / scx_bpfland / scx_rusty)".into()
                }),
            },
            IsolationLayer {
                id: "ublk".into(),
                name: "ublk io_uring Userspace Block Subsystem".into(),
                ring: "Ring 3 (Block Isolation)".into(),
                active: ublk_ready,
                weight: 15,
                detail: if ublk_ready {
                    format!(
                        "/dev/ublk-control ready (achrust-ublk daemon: {})",
                        if ublk_bin {
                            "installed"
                        } else {
                            "available in workspace"
                        }
                    )
                } else {
                    "ublk_drv module not active".into()
                },
                recommendation: (!ublk_ready)
                    .then(|| "Enable CONFIG_BLK_DEV_UBLK=y or run `modprobe ublk_drv`".into()),
            },
            IsolationLayer {
                id: "bpf-lsm".into(),
                name: "Aya eBPF LSM Verifier Sandbox".into(),
                ring: "Ring 0 (Verified Sandbox)".into(),
                active: bpf_lsm,
                weight: 15,
                detail: if bpf_lsm {
                    "BPF LSM active in /sys/kernel/security/lsm".into()
                } else {
                    "BPF LSM not in kernel lsm= boot parameter".into()
                },
                recommendation: (!bpf_lsm).then(|| {
                    "Add `lsm=landlock,lockdown,yama,integrity,apparmor,bpf` to Limine cmdline"
                        .into()
                }),
            },
            IsolationLayer {
                id: "rust-userland".into(),
                name: "Pragmatic Rust Userland (sudo-rs & guarded uutils)".into(),
                ring: "Ring 3 (Memory-Safe Core)".into(),
                active: sudo_rs || uutils_guarded,
                weight: 10,
                detail: format!(
                    "sudo-rs: {}, guarded uutils: {}",
                    if sudo_rs { "installed" } else { "missing" },
                    if uutils_guarded {
                        "installed"
                    } else {
                        "missing"
                    }
                ),
                recommendation: (!(sudo_rs && uutils_guarded)).then(|| {
                    "Install `sudo-rs` and run `achrust-rust-userland-check --enable`".into()
                }),
            },
        ];

        let score_percent = compute_score(&layers);
        Self {
            kernel_release,
            sched_ext_state: scx_state,
            sched_ext_ops: scx_ops,
            layers,
            score_percent,
        }
    }
}

pub fn compute_score(layers: &[IsolationLayer]) -> u8 {
    let total_weight: u32 = layers.iter().map(|l| u32::from(l.weight)).sum();
    if total_weight == 0 {
        return 0;
    }
    let active_weight: u32 = layers
        .iter()
        .filter(|l| l.active)
        .map(|l| u32::from(l.weight))
        .sum();
    ((active_weight * 100) / total_weight) as u8
}

fn detect_config_rust(kernel_release: &str) -> bool {
    let boot_cfg = format!("/boot/config-{kernel_release}");
    if let Ok(content) = fs::read_to_string(&boot_cfg) {
        return content.lines().any(|l| l.trim() == "CONFIG_RUST=y");
    }
    Path::new("/sys/module/achrust_guard").exists() || Path::new("/dev/achrust_guard").exists()
}

fn read_guard_miscdev_telemetry() -> Option<String> {
    let raw = fs::read_to_string("/dev/achrust_guard").ok()?;
    parse_guard_telemetry_summary(&raw)
}

/// Parses key=value Ring 0 telemetry lines emitted by `/dev/achrust_guard`.
pub fn parse_guard_telemetry_summary(raw: &str) -> Option<String> {
    let mut epoch = None;
    let mut strict = None;
    let mut alerts = None;
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "boot_epoch_tag" => epoch = Some(v.trim().to_string()),
                "strict_mode" => strict = Some(v.trim().to_string()),
                "tamper_alerts" => alerts = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    if epoch.is_none() && strict.is_none() {
        return None;
    }
    Some(format!(
        "epoch={}, strict={}, alerts={}",
        epoch.as_deref().unwrap_or("?"),
        strict.as_deref().unwrap_or("?"),
        alerts.as_deref().unwrap_or("0")
    ))
}

fn detect_sched_ext() -> (String, Option<String>) {
    let state = fs::read_to_string("/sys/kernel/sched_ext/state")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unsupported".to_string());
    let ops = fs::read_to_string("/sys/kernel/sched_ext/root/ops")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    (state, ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_weighted_isolation_score() {
        let layers = vec![
            IsolationLayer {
                id: "a".into(),
                name: "A".into(),
                ring: "Ring 0".into(),
                active: true,
                weight: 25,
                detail: String::new(),
                recommendation: None,
            },
            IsolationLayer {
                id: "b".into(),
                name: "B".into(),
                ring: "Ring 3".into(),
                active: false,
                weight: 75,
                detail: String::new(),
                recommendation: None,
            },
        ];
        assert_eq!(compute_score(&layers), 25);
    }

    #[test]
    fn parses_achrust_guard_miscdev_telemetry() {
        let raw = "abi_version=1\nboot_epoch_tag=0xac01\nstrict_mode=1\ntamper_alerts=0\n";
        let summary = parse_guard_telemetry_summary(raw).unwrap();
        assert_eq!(summary, "epoch=0xac01, strict=1, alerts=0");
    }
}
