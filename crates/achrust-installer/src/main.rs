// SPDX-License-Identifier: GPL-3.0-only
mod plan;

use achrust_core::exec::{DryRunRunner, SystemRunner};
use achrust_core::hardware::HardwareProfile;
use anyhow::Result;
use clap::Parser;
use plan::{InstallConfig, InstallPlan};

#[cfg(feature = "gui")]
slint::include_modules!();

#[derive(Debug, Parser)]
#[command(
    name = "achrust-installer",
    about = "AchrustOS Rust + Slint OS Installer"
)]
struct Cli {
    /// Run in headless CLI mode without opening a GUI window.
    #[arg(long)]
    headless: bool,

    /// Safe dry-run mode (never modifies disks).
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    dry_run: bool,

    /// Target block device (e.g. /dev/nvme0n1 or /dev/vda).
    #[arg(long, default_value = "/dev/vda")]
    disk: String,

    /// Preserve existing EFI/Windows partitions instead of wiping the whole disk.
    #[arg(long, default_value_t = false)]
    dual_boot: bool,

    /// Existing EFI partition path when `--dual-boot` is set.
    #[arg(long, default_value = "/dev/vda1")]
    efi_part: String,

    /// Target root partition path when `--dual-boot` is set.
    #[arg(long, default_value = "/dev/vda2")]
    root_part: String,

    /// Enable UEFI Secure Boot key generation & signing via `sbctl`.
    #[arg(long, default_value_t = false)]
    secure_boot: bool,

    #[arg(long, default_value = "achrust")]
    hostname: String,

    #[arg(long, default_value = "user")]
    username: String,

    /// User password (required only when `--dry-run false`).
    #[arg(long, default_value = "")]
    password: String,

    #[arg(long, default_value = "Asia/Ho_Chi_Minh")]
    timezone: String,

    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    luks: bool,

    /// LUKS2 passphrase (required only when `--dry-run false --luks true`).
    #[arg(long, default_value = "")]
    luks_passphrase: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let hw = HardwareProfile::detect();

    if cli.headless {
        let cfg = InstallConfig {
            disk: cli.disk,
            manual_dual_boot: cli.dual_boot,
            efi_partition: cli.efi_part,
            root_partition: cli.root_part,
            hostname: cli.hostname,
            username: cli.username,
            password: cli.password,
            timezone: cli.timezone,
            enable_luks: cli.luks,
            luks_passphrase: cli.luks_passphrase,
            enable_secure_boot: cli.secure_boot,
            enable_rust_kernel: true,
            enable_scx: true,
            enable_guarded_uutils: true,
            dry_run: cli.dry_run,
        };
        cfg.validate()?;
        let plan = InstallPlan::build(&cfg, &hw);
        println!("{}", plan.format_summary());
        if cfg.dry_run {
            let runner = DryRunRunner::new();
            let count = plan.execute_streaming(&runner, true, &mut |ev| {
                println!("{:5.1}% {}", ev.percent, ev.log_line);
            })?;
            println!(
                "\n[DRY-RUN COMPLETE] Verified {count} installation steps without modifying disks."
            );
        } else {
            let runner = SystemRunner;
            let count = plan.execute_streaming(&runner, false, &mut |ev| {
                if ev.is_stderr {
                    eprintln!("{:5.1}% {}", ev.percent, ev.log_line);
                } else {
                    println!("{:5.1}% {}", ev.percent, ev.log_line);
                }
            })?;
            println!("\n[INSTALL COMPLETE] AchrustOS installed cleanly ({count} steps).");
        }
        return Ok(());
    }

    #[cfg(feature = "gui")]
    {
        run_gui(hw, cli)?;
        Ok(())
    }

    #[cfg(not(feature = "gui"))]
    {
        eprintln!("Built without `gui` feature. Pass `--headless` to run CLI mode.");
        Ok(())
    }
}

#[cfg(feature = "gui")]
fn run_gui(hw: HardwareProfile, cli: Cli) -> Result<()> {
    let ui = InstallerWindow::new()?;

    let gpu_names: Vec<&str> = if hw.gpus.is_empty() {
        vec!["Generic / Virtual Display"]
    } else {
        hw.gpus.iter().map(|g| g.display_name()).collect()
    };
    let disk_list = if hw.storage_devices.is_empty() {
        cli.disk.clone()
    } else {
        hw.storage_devices
            .iter()
            .map(|d| format!("{} ({:.1} GiB, {})", d.path, d.size_gib(), d.kind_label()))
            .collect::<Vec<_>>()
            .join(", ")
    };

    ui.set_cpu_summary(format!("{} ({} threads)", hw.cpu_model, hw.cpu_cores).into());
    ui.set_isa_summary(hw.isa_level.as_str().into());
    ui.set_gpu_summary(gpu_names.join(" + ").into());
    ui.set_ram_summary(
        format!(
            "{} MiB RAM -> {} MiB zram (zstd)",
            hw.total_ram_mib,
            hw.recommended_zram_mib()
        )
        .into(),
    );
    ui.set_scx_summary(hw.recommended_scx_scheduler().into());
    ui.set_detected_disks(disk_list.into());
    ui.set_disk_path(cli.disk.into());
    ui.set_manual_dual_boot(cli.dual_boot);
    ui.set_efi_partition(cli.efi_part.into());
    ui.set_root_partition(cli.root_part.into());
    ui.set_hostname(cli.hostname.into());
    ui.set_username(cli.username.into());
    ui.set_password(cli.password.into());
    ui.set_timezone(cli.timezone.into());
    ui.set_enable_luks(cli.luks);
    ui.set_luks_passphrase(cli.luks_passphrase.into());
    ui.set_enable_secure_boot(cli.secure_boot);
    ui.set_dry_run_mode(cli.dry_run);
    // On a live ISO built without custom linux-achrust in /opt/achrust-repo, default to standard `linux`
    // so live pacstrap succeeds immediately; keep `true` when linux-achrust is bundled or on dev hosts.
    let local_repo = std::path::Path::new("/opt/achrust-repo");
    if local_repo.exists() && !plan::local_repo_has_package(local_repo, "linux-achrust-") {
        ui.set_enable_rust_kernel(false);
    }

    let ui_weak = ui.as_weak();
    let hw_for_plan = hw.clone();
    ui.on_generate_plan(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let cfg = read_config(&ui);
            let plan = InstallPlan::build(&cfg, &hw_for_plan);
            ui.set_plan_preview(plan.format_summary().into());
            ui.set_current_phase("Plan Ready".into());
            ui.set_install_progress(0.0);
            ui.set_install_status(
                format!(
                    "{} packages, {} execution steps",
                    plan.packages.len(),
                    plan.steps.len()
                )
                .into(),
            );
        }
    });

    let ui_weak = ui.as_weak();
    ui.on_start_install(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_installing() {
            return;
        }
        let cfg = read_config(&ui);
        if let Err(err) = cfg.validate() {
            ui.set_current_phase("Validation Error".into());
            ui.set_install_status(format!("{err}").into());
            return;
        }

        let plan = InstallPlan::build(&cfg, &hw);
        ui.set_is_installing(true);
        ui.set_install_progress(1.0);
        ui.set_current_phase("Starting".into());
        ui.set_install_status(
            if cfg.dry_run {
                "Running safe dry-run verification..."
            } else {
                "Executing live disk installation..."
            }
            .into(),
        );
        ui.set_plan_preview(String::new().into());

        let worker_ui = ui.as_weak();
        let dry_run = cfg.dry_run;
        std::thread::spawn(move || {
            let mut log_buffer = String::new();
            let mut on_event = |ev: plan::InstallProgress| {
                if !log_buffer.is_empty() {
                    log_buffer.push('\n');
                }
                log_buffer.push_str(&ev.log_line);
                // Cap displayed log buffer at ~32 KiB for snappy Slint layout performance
                if log_buffer.len() > 32_768 {
                    let cut = log_buffer.len() - 28_000;
                    if let Some(nl) = log_buffer[cut..].find('\n') {
                        log_buffer.drain(..cut + nl + 1);
                    }
                }
                let ui_handle = worker_ui.clone();
                let phase = ev.phase;
                let pct = ev.percent;
                let snapshot_log = log_buffer.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_handle.upgrade() {
                        ui.set_current_phase(phase.into());
                        ui.set_install_progress(pct);
                        ui.set_plan_preview(snapshot_log.into());
                    }
                });
            };

            let result = if dry_run {
                let runner = DryRunRunner::new();
                plan.execute_streaming(&runner, true, &mut on_event)
            } else {
                let runner = SystemRunner;
                plan.execute_streaming(&runner, false, &mut on_event)
            };

            let ui_done = worker_ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_done.upgrade() {
                    ui.set_is_installing(false);
                    match result {
                        Ok(count) => {
                            ui.set_install_progress(100.0);
                            ui.set_current_phase("Done".into());
                            ui.set_install_status(
                                format!(
                                    "{} completed cleanly ({count} steps).",
                                    if dry_run { "Dry-run" } else { "Installation" }
                                )
                                .into(),
                            );
                        }
                        Err(e) => {
                            ui.set_current_phase("Failed".into());
                            ui.set_install_status(format!("Failed: {e}").into());
                        }
                    }
                }
            });
        });
    });

    ui.run()?;
    Ok(())
}

#[cfg(feature = "gui")]
fn read_config(ui: &InstallerWindow) -> InstallConfig {
    InstallConfig {
        disk: ui.get_disk_path().to_string(),
        manual_dual_boot: ui.get_manual_dual_boot(),
        efi_partition: ui.get_efi_partition().to_string(),
        root_partition: ui.get_root_partition().to_string(),
        hostname: ui.get_hostname().to_string(),
        username: ui.get_username().to_string(),
        password: ui.get_password().to_string(),
        timezone: ui.get_timezone().to_string(),
        enable_luks: ui.get_enable_luks(),
        luks_passphrase: ui.get_luks_passphrase().to_string(),
        enable_secure_boot: ui.get_enable_secure_boot(),
        enable_rust_kernel: ui.get_enable_rust_kernel(),
        enable_scx: ui.get_enable_scx(),
        enable_guarded_uutils: ui.get_enable_guarded_uutils(),
        dry_run: ui.get_dry_run_mode(),
    }
}
