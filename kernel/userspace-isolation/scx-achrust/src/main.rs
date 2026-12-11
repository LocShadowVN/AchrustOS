//! `scx-achrust`: Supervisor for crash-isolated Ring 3 Rust `sched_ext` CPU schedulers.
//!
//! Instead of modifying monolithic Ring 0 scheduler C code directly, AchrustOS
//! offloads scheduling policy to `scx_lavd`, `scx_bpfland`, or `scx_rusty`. If
//! the userspace scheduler exits or faults, the Linux `sched_ext` watchdog
//! seamlessly restores EEVDF without causing a kernel panic.

use std::fs;
use std::path::Path;
use std::process::Command;

use achrust_core::hardware::HardwareProfile;
use achrust_core::sysctl::PerformanceProfile;
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "scx-achrust",
    about = "AchrustOS sched_ext Rust Scheduler Supervisor"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Inspect `/sys/kernel/sched_ext` kernel ABI & installed `scx_*` Rust schedulers.
    Status,
    /// Print or launch the recommended Rust `sched_ext` scheduler for a profile.
    Launch {
        #[arg(default_value = "balanced")]
        profile: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

const KNOWN_SCHEDULERS: &[&str] = &["scx_lavd", "scx_bpfland", "scx_rusty", "scx_flash"];

fn main() -> Result<()> {
    let cli = Cli::parse();
    let hw = HardwareProfile::detect();

    match cli.command.unwrap_or(Commands::Status) {
        Commands::Status => {
            let state =
                read_sysfs("/sys/kernel/sched_ext/state").unwrap_or_else(|| "unsupported".into());
            let ops = read_sysfs("/sys/kernel/sched_ext/root/ops")
                .unwrap_or_else(|| "none (EEVDF)".into());
            let installed = find_installed_schedulers();
            println!("=== scx-achrust (Ring 3 Crash-Isolated CPU Scheduler) ===");
            println!("  Kernel ABI state    : {state}");
            println!("  Active ops          : {ops}");
            println!("  Recommended default : {}", hw.recommended_scx_scheduler());
            println!(
                "  Installed binaries  : {}",
                if installed.is_empty() {
                    "none (install `scx-scheds` on Arch Linux)".to_string()
                } else {
                    installed.join(", ")
                }
            );
        }
        Commands::Launch { profile, dry_run } => {
            let prof = PerformanceProfile::parse(&profile)
                .with_context(|| format!("invalid profile `{profile}`"))?;
            let (bin, args) = prof.scx_scheduler_cmd(&hw);
            println!(
                "[scx-achrust] profile={} -> {} {}",
                prof.as_str(),
                bin,
                args.join(" ")
            );
            if dry_run {
                println!("[scx-achrust] dry-run mode active; scheduler not spawned.");
                return Ok(());
            }
            if !Path::new("/sys/kernel/sched_ext/state").exists() {
                anyhow::bail!(
                    "kernel lacks CONFIG_SCHED_CLASS_EXT=y; staying safely on in-kernel EEVDF"
                );
            }
            let status = Command::new(bin)
                .args(&args)
                .status()
                .with_context(|| format!("failed to launch `{bin}` (install `scx-scheds`)"))?;
            if !status.success() {
                eprintln!(
                    "[scx-achrust] `{bin}` exited with {status}; Linux sched_ext watchdog restored EEVDF safely."
                );
            }
        }
    }
    Ok(())
}

fn read_sysfs(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn find_installed_schedulers() -> Vec<String> {
    let mut found = Vec::new();
    for bin in KNOWN_SCHEDULERS {
        let usr_bin = format!("/usr/bin/{bin}");
        let local_bin = format!("/usr/local/bin/{bin}");
        if Path::new(&usr_bin).exists() || Path::new(&local_bin).exists() {
            found.push((*bin).to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use achrust_core::hardware::{CpuVendor, IsaLevel};

    #[test]
    fn maps_gaming_profile_to_scx_lavd() {
        let hw = HardwareProfile {
            cpu_model: "Test CPU".into(),
            cpu_vendor: CpuVendor::Amd,
            cpu_cores: 8,
            isa_level: IsaLevel::X86_64V3,
            gpus: vec![],
            total_ram_mib: 16384,
            has_battery: true,
            storage_devices: vec![],
        };
        let (bin, args) = PerformanceProfile::Gaming.scx_scheduler_cmd(&hw);
        assert_eq!(bin, "scx_lavd");
        assert_eq!(args, vec!["--performance"]);
    }
}
