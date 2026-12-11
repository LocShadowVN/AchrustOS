// SPDX-License-Identifier: GPL-3.0-only
mod engine;

use std::path::Path;

use achrust_core::btrfs::{self, SnapshotKind};
use achrust_core::exec::{DryRunRunner, SystemRunner};
use anyhow::Result;
use clap::{Parser, Subcommand};
use engine::{
    UpdaterConfig, UpdaterProgress, check_pending_updates, count_installed_packages,
    execute_rollback_streaming, run_transactional_upgrade_streaming,
};

#[cfg(feature = "gui")]
slint::include_modules!();

#[derive(Debug, Parser)]
#[command(
    name = "achrust-updater",
    about = "AchrustOS Transactional Btrfs Updater"
)]
struct Cli {
    /// Launch the Slint GUI window.
    #[arg(long)]
    gui: bool,

    /// Safe dry-run mode (no filesystem mutations).
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    dry_run: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show ALPM package count & available Btrfs snapshots.
    Status,
    /// Check for pending Arch updates.
    Check,
    /// Run a transactional Btrfs snapshot + upgrade with automatic failure recovery.
    Upgrade {
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        aur: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        auto_rollback: bool,
    },
    /// Create a manual read-only Btrfs snapshot.
    Snapshot {
        #[arg(default_value = "manual")]
        label: String,
    },
    /// Rollback root subvolume `@` to a chosen snapshot ID.
    Rollback {
        snapshot_id: String,
        #[arg(long, default_value = "/mnt/btrfs-top")]
        btrfs_top: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.gui {
        #[cfg(feature = "gui")]
        {
            return run_gui(cli.dry_run);
        }
        #[cfg(not(feature = "gui"))]
        {
            anyhow::bail!("Built without `gui` feature.");
        }
    }

    let cfg = UpdaterConfig::default();
    match cli.command.unwrap_or(Commands::Status) {
        Commands::Status => {
            let pkg_count = count_installed_packages(Path::new("/var/lib/pacman/local"));
            let snaps = btrfs::list_snapshots(&cfg.snapshots_dir).unwrap_or_default();
            println!("AchrustOS Updater Status");
            println!("  ALPM local packages : {pkg_count}");
            println!("  Btrfs snapshots     : {}", snaps.len());
            for s in snaps.iter().take(10) {
                println!("    - {} (kind: {:?})", s.id, s.kind);
            }
        }
        Commands::Check => {
            let runner = SystemRunner;
            let updates = check_pending_updates(&runner);
            if updates.is_empty() {
                println!(
                    "No pending Arch updates detected (or `checkupdates` not installed on host)."
                );
            } else {
                println!("Pending updates ({}):", updates.len());
                for u in updates {
                    let tag = if u.is_kernel { " [CORE/KERNEL]" } else { "" };
                    println!("  {} {} -> {}{tag}", u.name, u.old_version, u.new_version);
                }
            }
        }
        Commands::Upgrade { aur, auto_rollback } => {
            let mut cfg = cfg;
            cfg.include_aur = aur;
            cfg.auto_rollback_on_failure = auto_rollback;
            let mut on_progress = |ev: UpdaterProgress| {
                if ev.is_stderr {
                    eprintln!("{:5.1}% [{}] {}", ev.percent, ev.stage, ev.line);
                } else {
                    println!("{:5.1}% [{}] {}", ev.percent, ev.stage, ev.line);
                }
            };
            let report = if cli.dry_run {
                let runner = DryRunRunner::new();
                run_transactional_upgrade_streaming(&runner, &cfg, true, &mut on_progress)?
            } else {
                let runner = SystemRunner;
                run_transactional_upgrade_streaming(&runner, &cfg, false, &mut on_progress)?
            };
            if report.auto_rolled_back {
                println!(
                    "System automatically rolled back to snapshot `{}`.",
                    report.pre_snapshot.id
                );
            }
        }
        Commands::Snapshot { label } => {
            let snap = if cli.dry_run {
                let runner = DryRunRunner::new();
                btrfs::create_snapshot(
                    &runner,
                    &cfg.root_subvol,
                    &cfg.snapshots_dir,
                    SnapshotKind::Manual,
                    &label,
                    true,
                )?
            } else {
                let runner = SystemRunner;
                btrfs::create_snapshot(
                    &runner,
                    &cfg.root_subvol,
                    &cfg.snapshots_dir,
                    SnapshotKind::Manual,
                    &label,
                    true,
                )?
            };
            println!("Snapshot created: {} -> {}", snap.id, snap.path.display());
        }
        Commands::Rollback {
            snapshot_id,
            btrfs_top,
        } => {
            let mut on_progress = |ev: UpdaterProgress| {
                println!("{:5.1}% {}", ev.percent, ev.line);
            };
            let log = if cli.dry_run {
                let runner = DryRunRunner::new();
                execute_rollback_streaming(
                    &runner,
                    &btrfs_top,
                    &snapshot_id,
                    "rollback",
                    &mut on_progress,
                )?
            } else {
                let runner = SystemRunner;
                execute_rollback_streaming(
                    &runner,
                    &btrfs_top,
                    &snapshot_id,
                    "rollback",
                    &mut on_progress,
                )?
            };
            println!(
                "Rollback finished ({}, {} operations).",
                if cli.dry_run { "DRY-RUN" } else { "LIVE" },
                log.len()
            );
        }
    }

    Ok(())
}

#[cfg(feature = "gui")]
fn run_gui(dry_run: bool) -> Result<()> {
    let ui = UpdaterWindow::new()?;
    let cfg = UpdaterConfig::default();

    let pkg_count = count_installed_packages(Path::new("/var/lib/pacman/local"));
    ui.set_pkg_count(format!("{pkg_count} Arch packages").into());
    ui.set_dry_run_mode(dry_run);
    refresh_snapshots(&ui, &cfg);

    // Background update check
    let ui_weak = ui.as_weak();
    ui.on_check_updates(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_busy() {
            return;
        }
        ui.set_is_busy(true);
        ui.set_active_stage("Checking Repositories".into());
        ui.set_progress_percent(25.0);
        ui.set_status_banner("Querying Arch repositories...".into());

        let worker_ui = ui.as_weak();
        std::thread::spawn(move || {
            let updates = check_pending_updates(&SystemRunner);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = worker_ui.upgrade() {
                    ui.set_is_busy(false);
                    ui.set_progress_percent(100.0);
                    ui.set_active_stage("Idle".into());
                    if updates.is_empty() {
                        ui.set_pending_list(
                            "System up to date (or pacman/checkupdates unavailable on host)."
                                .into(),
                        );
                        ui.set_status_banner("Update check completed: 0 pending updates.".into());
                    } else {
                        let text = updates
                            .iter()
                            .map(|u| {
                                let k = if u.is_kernel { " [KERNEL]" } else { "" };
                                format!("{}  {} -> {}{k}", u.name, u.old_version, u.new_version)
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.set_pending_list(text.into());
                        ui.set_status_banner(
                            format!("{} updates ready for transactional upgrade.", updates.len())
                                .into(),
                        );
                    }
                }
            });
        });
    });

    // Background manual snapshot
    let ui_weak = ui.as_weak();
    let cfg_snap = cfg.clone();
    ui.on_create_manual_snapshot(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_busy() {
            return;
        }
        let dry = ui.get_dry_run_mode();
        ui.set_is_busy(true);
        ui.set_active_stage("Creating Snapshot".into());
        ui.set_progress_percent(40.0);

        let worker_ui = ui.as_weak();
        let cfg_clone = cfg_snap.clone();
        std::thread::spawn(move || {
            let res = if dry {
                btrfs::create_snapshot(
                    &DryRunRunner::new(),
                    &cfg_clone.root_subvol,
                    &cfg_clone.snapshots_dir,
                    SnapshotKind::Manual,
                    "gui",
                    true,
                )
            } else {
                btrfs::create_snapshot(
                    &SystemRunner,
                    &cfg_clone.root_subvol,
                    &cfg_clone.snapshots_dir,
                    SnapshotKind::Manual,
                    "gui",
                    true,
                )
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = worker_ui.upgrade() {
                    ui.set_is_busy(false);
                    ui.set_progress_percent(100.0);
                    ui.set_active_stage("Idle".into());
                    match res {
                        Ok(s) => {
                            ui.set_rollback_target(s.id.clone().into());
                            ui.set_tx_log(
                                format!("Created manual snapshot: {} (dry-run={dry})", s.id).into(),
                            );
                            refresh_snapshots(&ui, &cfg_clone);
                        }
                        Err(e) => ui.set_tx_log(format!("Snapshot failed: {e}").into()),
                    }
                }
            });
        });
    });

    // Background streaming transactional upgrade with auto-rollback
    let ui_weak = ui.as_weak();
    let cfg_upg = cfg.clone();
    ui.on_run_transactional_upgrade(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_busy() {
            return;
        }
        let mut run_cfg = cfg_upg.clone();
        run_cfg.include_aur = ui.get_include_aur();
        run_cfg.auto_rollback_on_failure = ui.get_auto_rollback();
        let dry = ui.get_dry_run_mode();

        ui.set_is_busy(true);
        ui.set_progress_percent(2.0);
        ui.set_active_stage("Starting Transaction".into());
        ui.set_tx_log(String::new().into());

        let worker_ui = ui.as_weak();
        std::thread::spawn(move || {
            let mut log_buf = String::new();
            let mut on_progress = |ev: UpdaterProgress| {
                if !log_buf.is_empty() {
                    log_buf.push('\n');
                }
                log_buf.push_str(&ev.line);
                let ui_step = worker_ui.clone();
                let pct = ev.percent;
                let stage = ev.stage;
                let snap = log_buf.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_step.upgrade() {
                        ui.set_progress_percent(pct);
                        ui.set_active_stage(stage.into());
                        ui.set_tx_log(snap.into());
                    }
                });
            };

            let res = if dry {
                run_transactional_upgrade_streaming(
                    &DryRunRunner::new(),
                    &run_cfg,
                    true,
                    &mut on_progress,
                )
            } else {
                run_transactional_upgrade_streaming(
                    &SystemRunner,
                    &run_cfg,
                    false,
                    &mut on_progress,
                )
            };

            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = worker_ui.upgrade() {
                    ui.set_is_busy(false);
                    match res {
                        Ok(report) => {
                            ui.set_progress_percent(100.0);
                            if report.auto_rolled_back {
                                ui.set_active_stage("Auto-Rolled Back".into());
                                ui.set_status_banner(
                                    format!(
                                        "Upgrade failed and auto-rolled back to {}",
                                        report.pre_snapshot.id
                                    )
                                    .into(),
                                );
                            } else {
                                ui.set_active_stage("Complete".into());
                                ui.set_status_banner(
                                    format!(
                                        "Transactional upgrade finished (pre: {})",
                                        report.pre_snapshot.id
                                    )
                                    .into(),
                                );
                            }
                            ui.set_rollback_target(report.pre_snapshot.id.into());
                            refresh_snapshots(&ui, &run_cfg);
                        }
                        Err(e) => {
                            ui.set_active_stage("Failed".into());
                            ui.set_status_banner(format!("Upgrade failed: {e}").into());
                        }
                    }
                }
            });
        });
    });

    // Background snapshot rollback
    let ui_weak = ui.as_weak();
    let cfg_rb = cfg.clone();
    ui.on_trigger_rollback(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_busy() {
            return;
        }
        let target = ui.get_rollback_target().to_string();
        if target.trim().is_empty() {
            ui.set_status_banner("Enter a snapshot ID before triggering rollback.".into());
            return;
        }
        let dry = ui.get_dry_run_mode();
        let top = cfg_rb.btrfs_top_mount.clone();
        ui.set_is_busy(true);
        ui.set_progress_percent(15.0);
        ui.set_active_stage("Btrfs Rollback".into());
        ui.set_tx_log(String::new().into());

        let worker_ui = ui.as_weak();
        std::thread::spawn(move || {
            let mut log_buf = String::new();
            let mut on_progress = |ev: UpdaterProgress| {
                if !log_buf.is_empty() {
                    log_buf.push('\n');
                }
                log_buf.push_str(&ev.line);
                let ui_step = worker_ui.clone();
                let pct = ev.percent;
                let snap = log_buf.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_step.upgrade() {
                        ui.set_progress_percent(pct);
                        ui.set_tx_log(snap.into());
                    }
                });
            };
            let res = if dry {
                execute_rollback_streaming(
                    &DryRunRunner::new(),
                    &top,
                    &target,
                    "gui-rollback",
                    &mut on_progress,
                )
            } else {
                execute_rollback_streaming(
                    &SystemRunner,
                    &top,
                    &target,
                    "gui-rollback",
                    &mut on_progress,
                )
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = worker_ui.upgrade() {
                    ui.set_is_busy(false);
                    ui.set_progress_percent(100.0);
                    match res {
                        Ok(steps) => {
                            ui.set_active_stage("Rollback Complete".into());
                            ui.set_status_banner(
                                format!(
                                    "Rollback to `{target}` finished ({} ops, dry-run={dry}).",
                                    steps.len()
                                )
                                .into(),
                            );
                        }
                        Err(e) => {
                            ui.set_active_stage("Rollback Failed".into());
                            ui.set_status_banner(format!("Rollback failed: {e}").into());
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
fn refresh_snapshots(ui: &UpdaterWindow, cfg: &UpdaterConfig) {
    let snaps = btrfs::list_snapshots(&cfg.snapshots_dir).unwrap_or_default();
    if snaps.is_empty() {
        ui.set_snapshot_list(
            "No snapshots in /.snapshots yet. First upgrade will create one automatically.".into(),
        );
    } else {
        if ui.get_rollback_target().is_empty() {
            ui.set_rollback_target(snaps[0].id.clone().into());
        }
        let text = snaps
            .iter()
            .map(|s| format!("• {} [{:?}]", s.id, s.kind))
            .collect::<Vec<_>>()
            .join("\n");
        ui.set_snapshot_list(text.into());
    }
}
