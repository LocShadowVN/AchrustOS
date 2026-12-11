use achrust_core::hardware::HardwareProfile;
use achrust_core::isolation::IsolationReport;
use achrust_core::sysctl::{PerformanceProfile, generate_sysctl_config};
use anyhow::Result;
use clap::Parser;

#[cfg(feature = "gui")]
slint::include_modules!();

#[derive(Debug, Parser)]
#[command(
    name = "achrust-control",
    about = "AchrustOS Rust + Slint Control Center"
)]
struct Cli {
    /// Print dashboard telemetry to stdout and exit without launching GUI.
    #[arg(long)]
    headless: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let hw = HardwareProfile::detect();
    let iso = IsolationReport::probe();

    if cli.headless {
        println!(
            "Kernel: {} | Isolation Score: {}%",
            iso.kernel_release, iso.score_percent
        );
        println!("CPU: {} ({})", hw.cpu_model, hw.isa_level.as_str());
        for l in &iso.layers {
            println!(
                "  [{}] {} — {}",
                if l.active { "ACTIVE" } else { "OFF" },
                l.name,
                l.detail
            );
        }
        return Ok(());
    }

    #[cfg(feature = "gui")]
    {
        let ui = ControlWindow::new()?;
        populate_ui(&ui, &hw, &iso, PerformanceProfile::Balanced);

        let ui_weak = ui.as_weak();
        let hw_clone = hw.clone();
        ui.on_select_profile(move |name| {
            if let Some(ui) = ui_weak.upgrade() {
                let prof = PerformanceProfile::parse(&name).unwrap_or(PerformanceProfile::Balanced);
                let (scx, args) = prof.scx_scheduler_cmd(&hw_clone);
                let sysctl = generate_sysctl_config(prof, &hw_clone);
                let preview = format!(
                    "CPU Governor: {}\nCPU EPP: {}\nsched_ext: {} {}\n\n{sysctl}",
                    prof.cpu_governor(),
                    prof.energy_performance_preference(),
                    scx,
                    args.join(" ")
                );
                ui.set_profile_preview(preview.into());
            }
        });

        let ui_weak = ui.as_weak();
        ui.on_refresh_telemetry(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let fresh_hw = HardwareProfile::detect();
                let fresh_iso = IsolationReport::probe();
                populate_ui(&ui, &fresh_hw, &fresh_iso, PerformanceProfile::Balanced);
            }
        });

        ui.run()?;
        Ok(())
    }

    #[cfg(not(feature = "gui"))]
    {
        eprintln!("Built without `gui` feature. Pass `--headless`.");
        Ok(())
    }
}

#[cfg(feature = "gui")]
fn populate_ui(
    ui: &ControlWindow,
    hw: &HardwareProfile,
    iso: &IsolationReport,
    prof: PerformanceProfile,
) {
    ui.set_kernel_label(iso.kernel_release.clone().into());
    ui.set_isolation_score(i32::from(iso.score_percent));

    let hw_text = format!(
        "CPU: {} ({} threads, {})\nRAM: {} MiB (zram: {} MiB zstd)\nRecommended sched_ext: {}",
        hw.cpu_model,
        hw.cpu_cores,
        hw.isa_level.as_str(),
        hw.total_ram_mib,
        hw.recommended_zram_mib(),
        hw.recommended_scx_scheduler()
    );
    ui.set_hw_summary(hw_text.into());

    let layers_text = iso
        .layers
        .iter()
        .map(|l| {
            let status = if l.active {
                "● ACTIVE"
            } else {
                "○ INACTIVE"
            };
            let rec = l
                .recommendation
                .as_deref()
                .map(|r| format!("\n   Hint: {r}"))
                .unwrap_or_default();
            format!("{status}  {} [{}]\n   {}{rec}", l.name, l.ring, l.detail)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    ui.set_isolation_layers_text(layers_text.into());

    let (scx, args) = prof.scx_scheduler_cmd(hw);
    let sysctl = generate_sysctl_config(prof, hw);
    ui.set_profile_preview(
        format!(
            "CPU Governor: {}\nCPU EPP: {}\nsched_ext: {} {}\n\n{sysctl}",
            prof.cpu_governor(),
            prof.energy_performance_preference(),
            scx,
            args.join(" ")
        )
        .into(),
    );
}
