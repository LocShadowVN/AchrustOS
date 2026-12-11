// SPDX-License-Identifier: GPL-3.0-only
mod bundles;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use achrust_core::exec::{DryRunRunner, SystemRunner};
use achrust_core::hardware::HardwareProfile;
use achrust_core::isolation::IsolationReport;
use anyhow::Result;
use bundles::{BundleId, build_setup_commands, execute_setup_streaming};
use clap::{Parser, Subcommand};

#[cfg(feature = "gui")]
slint::include_modules!();

#[derive(Debug, Parser)]
#[command(
    name = "achrust-welcome",
    about = "AchrustOS First-Boot Welcome & 1-Click Stack Setup"
)]
struct Cli {
    /// Respect `~/.config/achrust/welcome-dismissed` and exit quietly if dismissed.
    #[arg(long)]
    autostart: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print available software stacks tailored to detected hardware.
    List,
    /// Install one or more bundles (`gaming`, `daily`, `dev`, `creator`).
    Install {
        bundles: Vec<String>,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        flathub: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        scx: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

fn dismissed_flag_path() -> PathBuf {
    let base = env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            PathBuf::from(home).join(".config")
        });
    base.join("achrust").join("welcome-dismissed")
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let hw = HardwareProfile::detect();

    if cli.autostart && dismissed_flag_path().exists() {
        return Ok(());
    }

    if let Some(cmd) = cli.command {
        match cmd {
            Commands::List => {
                println!("=== AchrustOS 1-Click Software Bundles ===");
                for b in [
                    BundleId::Daily,
                    BundleId::Gaming,
                    BundleId::Developer,
                    BundleId::Creator,
                ] {
                    println!("  {}: {}", b.title(), b.packages(&hw).join(", "));
                }
            }
            Commands::Install {
                bundles,
                flathub,
                scx,
                dry_run,
            } => {
                let parsed: Vec<BundleId> =
                    bundles.iter().filter_map(|s| BundleId::parse(s)).collect();
                let cmds = build_setup_commands(&parsed, flathub, scx, &hw);
                let mut log = |pct: f32, line: String| {
                    println!("{pct:5.1}% {line}");
                };
                if dry_run {
                    execute_setup_streaming(&DryRunRunner::new(), &cmds, &mut log)?;
                } else {
                    execute_setup_streaming(&SystemRunner, &cmds, &mut log)?;
                }
            }
        }
        return Ok(());
    }

    #[cfg(feature = "gui")]
    {
        run_gui(hw)?;
        Ok(())
    }

    #[cfg(not(feature = "gui"))]
    {
        eprintln!("Built without `gui` feature. Run `achrust-welcome list`.");
        Ok(())
    }
}

#[cfg(feature = "gui")]
fn run_gui(hw: HardwareProfile) -> Result<()> {
    let ui = WelcomeWindow::new()?;
    let iso = IsolationReport::probe();

    let gpus = if hw.gpus.is_empty() {
        "Generic Display".to_string()
    } else {
        hw.gpus
            .iter()
            .map(|g| g.display_name())
            .collect::<Vec<_>>()
            .join(" + ")
    };
    ui.set_hw_banner(
        format!(
            "{} ({})  •  {}  •  {} MiB RAM",
            hw.cpu_model,
            hw.isa_level.as_str(),
            gpus,
            hw.total_ram_mib
        )
        .into(),
    );
    ui.set_isolation_banner(
        format!(
            "Kernel: {}  •  Rust Isolation Score: {}%  •  Recommended sched_ext: {}",
            iso.kernel_release,
            iso.score_percent,
            hw.recommended_scx_scheduler()
        )
        .into(),
    );
    ui.set_show_on_startup(!dismissed_flag_path().exists());

    ui.on_toggle_autostart(|show| {
        let path = dismissed_flag_path();
        if show {
            let _ = fs::remove_file(path);
        } else {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, "dismissed\n");
        }
    });

    ui.on_open_control(|| {
        let _ = Command::new("achrust-control").spawn();
    });
    ui.on_open_updater(|| {
        let _ = Command::new("achrust-updater").arg("--gui").spawn();
    });

    let ui_weak = ui.as_weak();
    ui.on_apply_setup(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        if ui.get_is_busy() {
            return;
        }
        let mut selected = Vec::new();
        if ui.get_select_daily() {
            selected.push(BundleId::Daily);
        }
        if ui.get_select_gaming() {
            selected.push(BundleId::Gaming);
        }
        if ui.get_select_dev() {
            selected.push(BundleId::Developer);
        }
        if ui.get_select_creator() {
            selected.push(BundleId::Creator);
        }
        let flathub = ui.get_enable_flathub();
        let scx = ui.get_enable_scx();
        let dry = ui.get_dry_run_mode();

        let cmds = build_setup_commands(&selected, flathub, scx, &hw);
        if cmds.is_empty() {
            ui.set_status_text("Select at least one bundle or option first.".into());
            return;
        }

        ui.set_is_busy(true);
        ui.set_progress_percent(5.0);
        ui.set_status_text("Applying selected AchrustOS stacks...".into());
        ui.set_output_log(String::new().into());

        let worker_ui = ui.as_weak();
        std::thread::spawn(move || {
            let mut buf = String::new();
            let mut on_progress = |pct: f32, line: String| {
                if !buf.is_empty() {
                    buf.push('\n');
                }
                buf.push_str(&line);
                let handle = worker_ui.clone();
                let snap = buf.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = handle.upgrade() {
                        ui.set_progress_percent(pct);
                        ui.set_output_log(snap.into());
                    }
                });
            };

            let res = if dry {
                execute_setup_streaming(&DryRunRunner::new(), &cmds, &mut on_progress)
            } else {
                execute_setup_streaming(&SystemRunner, &cmds, &mut on_progress)
            };

            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = worker_ui.upgrade() {
                    ui.set_is_busy(false);
                    match res {
                        Ok(n) => {
                            ui.set_progress_percent(100.0);
                            ui.set_status_text(
                                format!("Finished {n} setup operations cleanly.").into(),
                            );
                        }
                        Err(e) => {
                            ui.set_status_text(format!("Setup failed: {e}").into());
                        }
                    }
                }
            });
        });
    });

    ui.run()?;
    Ok(())
}
