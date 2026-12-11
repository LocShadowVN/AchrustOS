//! `achrust-hwd`: Pure-Rust hardware optimization & monolithic-mitigation daemon.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use achrust_core::hardware::HardwareProfile;
use achrust_core::isolation::IsolationReport;
use achrust_core::sysctl::{
    PerformanceProfile, generate_io_scheduler_udev_rules, generate_sysctl_config,
    generate_zram_config,
};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "achrust-hwd",
    about = "AchrustOS Hardware Optimization & Isolation Daemon"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print detected hardware, recommended tuning, and Rust isolation audit.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Emit or apply hardware profile (balanced | gaming | performance | powersaver).
    Apply {
        #[arg(default_value = "balanced")]
        profile: String,
        /// Write generated configs to /etc (requires root); defaults to dry-run stdout preview.
        #[arg(long)]
        write: bool,
    },
    /// Run background watchdog loop monitoring sched_ext fallback & thermal/power policy.
    Daemon {
        #[arg(long, default_value = "balanced")]
        profile: String,
        #[arg(long, default_value_t = 30)]
        interval_secs: u64,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let hw = HardwareProfile::detect();
    let iso = IsolationReport::probe();

    match cli.command.unwrap_or(Commands::Status { json: false }) {
        Commands::Status { json } => {
            if json {
                let payload = serde_json::json!({
                    "hardware": hw,
                    "isolation": iso,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                print_human_status(&hw, &iso);
            }
        }
        Commands::Apply { profile, write } => {
            let prof = PerformanceProfile::parse(&profile).with_context(|| {
                format!("unknown profile `{profile}` (use balanced|gaming|performance|powersaver)")
            })?;
            apply_profile(&hw, prof, write)?;
        }
        Commands::Daemon {
            profile,
            interval_secs,
        } => {
            let prof = PerformanceProfile::parse(&profile).unwrap_or(PerformanceProfile::Balanced);
            eprintln!(
                "[achrust-hwd] starting daemon (profile={}, recommended_scx={}, interval={}s)",
                prof.as_str(),
                hw.recommended_scx_scheduler(),
                interval_secs
            );
            loop {
                let report = IsolationReport::probe();
                eprintln!(
                    "[achrust-hwd] heartbeat: kernel={} scx={} isolation_score={}%",
                    report.kernel_release, report.sched_ext_state, report.score_percent
                );
                thread::sleep(Duration::from_secs(interval_secs.max(5)));
            }
        }
    }
    Ok(())
}

fn print_human_status(hw: &HardwareProfile, iso: &IsolationReport) {
    println!("=== AchrustOS Hardware Profile ===");
    println!(
        "  CPU           : {} ({} threads, {:?})",
        hw.cpu_model, hw.cpu_cores, hw.cpu_vendor
    );
    println!("  ISA Level     : {}", hw.isa_level.as_str());
    println!(
        "  Microcode     : {}",
        hw.microcode_package().unwrap_or("none")
    );
    println!(
        "  GPUs          : {}",
        if hw.gpus.is_empty() {
            "none/virtual".to_string()
        } else {
            hw.gpus
                .iter()
                .map(|g| g.display_name())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!(
        "  RAM / ZRAM    : {} MiB RAM -> {} MiB zram (zstd)",
        hw.total_ram_mib,
        hw.recommended_zram_mib()
    );
    println!(
        "  Chassis       : {}",
        if hw.has_battery {
            "Laptop / Battery"
        } else {
            "Desktop / Workstation"
        }
    );
    println!("  Default SCX   : {}", hw.recommended_scx_scheduler());
    println!("  Block Devices : {}", hw.storage_devices.len());
    for d in &hw.storage_devices {
        println!(
            "    - {} ({:.1} GiB, {})",
            d.path,
            d.size_gib(),
            d.kind_label()
        );
    }

    println!("\n=== Hybrid Rust Kernel Isolation Audit ===");
    println!("  Kernel        : {}", iso.kernel_release);
    println!("  Isolation     : {}%", iso.score_percent);
    for layer in &iso.layers {
        let icon = if layer.active { "[OK]" } else { "[--]" };
        println!(
            "  {icon} {:<42} ({}) - {}",
            layer.name, layer.ring, layer.detail
        );
    }
}

fn apply_profile(hw: &HardwareProfile, profile: PerformanceProfile, write: bool) -> Result<()> {
    let sysctl = generate_sysctl_config(profile, hw);
    let zram = generate_zram_config(hw);
    let udev = generate_io_scheduler_udev_rules();
    let (scx_bin, scx_args) = profile.scx_scheduler_cmd(hw);

    if !write {
        println!("[DRY-RUN] Profile `{}` plan:", profile.as_str());
        println!("  CPU Governor : {}", profile.cpu_governor());
        println!(
            "  CPU EPP      : {}",
            profile.energy_performance_preference()
        );
        println!("  sched_ext    : {} {}", scx_bin, scx_args.join(" "));
        println!("\n--- /etc/sysctl.d/99-achrust.conf ---\n{sysctl}");
        println!("--- /etc/systemd/zram-generator.conf ---\n{zram}");
        println!("--- /etc/udev/rules.d/60-achrust-ioschedulers.rules ---\n{udev}");
        return Ok(());
    }

    write_file_checked(&PathBuf::from("/etc/sysctl.d/99-achrust.conf"), &sysctl)?;
    write_file_checked(&PathBuf::from("/etc/systemd/zram-generator.conf"), &zram)?;
    write_file_checked(
        &PathBuf::from("/etc/udev/rules.d/60-achrust-ioschedulers.rules"),
        udev,
    )?;
    apply_cpu_tuning(profile);
    println!("Applied AchrustOS `{}` hardware profile.", profile.as_str());
    Ok(())
}

fn write_file_checked(path: &PathBuf, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content).with_context(|| format!("failed writing {}", path.display()))
}

fn apply_cpu_tuning(profile: PerformanceProfile) {
    let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let cpufreq = entry.path().join("cpufreq");
        let _ = fs::write(cpufreq.join("scaling_governor"), profile.cpu_governor());
        let _ = fs::write(
            cpufreq.join("energy_performance_preference"),
            profile.energy_performance_preference(),
        );
    }
}
