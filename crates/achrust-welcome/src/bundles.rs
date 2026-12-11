// SPDX-License-Identifier: GPL-3.0-only
//! Software bundle & first-boot task planner for AchrustOS Welcome.

use achrust_core::Result;
use achrust_core::exec::{CommandRunner, CommandSpec, StreamLine};
use achrust_core::hardware::{GpuVendor, HardwareProfile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleId {
    Gaming,
    Daily,
    Developer,
    Creator,
}

impl BundleId {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gaming" | "game" => Some(Self::Gaming),
            "daily" | "essentials" | "browser" => Some(Self::Daily),
            "dev" | "developer" | "rust" => Some(Self::Developer),
            "creator" | "media" | "creative" => Some(Self::Creator),
            _ => None,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Gaming => "Gaming & Proton Stack",
            Self::Daily => "Browsers, Codecs & Daily Essentials",
            Self::Developer => "Rust & Systems Developer Workstation",
            Self::Creator => "Creative, Video & Audio Production",
        }
    }

    /// Returns hardware-aware Arch packages for the selected user bundle.
    pub fn packages(&self, hw: &HardwareProfile) -> Vec<&'static str> {
        match self {
            Self::Gaming => {
                let mut pkgs = vec![
                    "steam",
                    "gamemode",
                    "lib32-gamemode",
                    "mangohud",
                    "lib32-mangohud",
                    "gamescope",
                    "lutris",
                    "wine-staging",
                    "vulkan-tools",
                ];
                if hw.has_nvidia() {
                    pkgs.push("lib32-nvidia-utils");
                }
                if hw.gpus.contains(&GpuVendor::Amd) {
                    pkgs.push("lib32-mesa");
                    pkgs.push("lib32-vulkan-radeon");
                }
                if hw.gpus.contains(&GpuVendor::Intel) {
                    pkgs.push("lib32-mesa");
                    pkgs.push("lib32-vulkan-intel");
                }
                pkgs
            }
            Self::Daily => vec![
                "firefox",
                "flatpak",
                "vlc",
                "libreoffice-fresh",
                "okular",
                "gwenview",
                "gst-plugins-good",
                "gst-plugins-bad",
                "gst-plugins-ugly",
                "gst-libav",
            ],
            Self::Developer => vec![
                "rustup",
                "clang",
                "lld",
                "cmake",
                "ninja",
                "gdb",
                "podman",
                "neovim",
                "github-cli",
                "ripgrep",
                "fd",
            ],
            Self::Creator => vec![
                "obs-studio",
                "ffmpeg",
                "gimp",
                "inkscape",
                "kdenlive",
                "pipewire-jack",
                "blender",
            ],
        }
    }
}

/// Builds the ordered system commands to install selected bundles and optional Flathub/sched_ext setup.
pub fn build_setup_commands(
    bundles: &[BundleId],
    enable_flathub: bool,
    enable_scx_service: bool,
    hw: &HardwareProfile,
) -> Vec<CommandSpec> {
    let mut cmds = Vec::new();
    let mut all_pkgs: Vec<&'static str> = Vec::new();
    for b in bundles {
        for pkg in b.packages(hw) {
            if !all_pkgs.contains(&pkg) {
                all_pkgs.push(pkg);
            }
        }
    }
    if enable_flathub && !all_pkgs.contains(&"flatpak") {
        all_pkgs.push("flatpak");
    }

    if !all_pkgs.is_empty() {
        let mut args = vec![
            "pacman".to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--noconfirm".to_string(),
        ];
        args.extend(all_pkgs.into_iter().map(String::from));
        cmds.push(CommandSpec::new("sudo", args));
    }

    if enable_flathub {
        cmds.push(CommandSpec::new(
            "flatpak",
            [
                "remote-add",
                "--if-not-exists",
                "flathub",
                "https://dl.flathub.org/repo/flathub.flatpakrepo",
            ],
        ));
    }

    if enable_scx_service {
        cmds.push(CommandSpec::new(
            "sudo",
            ["systemctl", "enable", "--now", "achrust-scx.service"],
        ));
    }

    cmds
}

pub fn execute_setup_streaming(
    runner: &dyn CommandRunner,
    cmds: &[CommandSpec],
    on_progress: &mut dyn FnMut(f32, String),
) -> Result<usize> {
    let total = cmds.len().max(1);
    for (idx, cmd) in cmds.iter().enumerate() {
        let pct = ((idx as f32) / (total as f32)) * 100.0;
        on_progress(
            pct,
            format!("[{}/{}] {}", idx + 1, cmds.len(), cmd.display_line()),
        );
        let mut cb = |sl: StreamLine| {
            on_progress(pct, format!("    {}", sl.line));
        };
        runner.run_streaming(cmd, &mut cb)?;
    }
    on_progress(
        100.0,
        format!("Completed {} setup operations cleanly.", cmds.len()),
    );
    Ok(cmds.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use achrust_core::exec::DryRunRunner;
    use achrust_core::hardware::{CpuVendor, IsaLevel};

    #[test]
    fn builds_gpu_aware_gaming_and_flathub_setup() {
        let hw = HardwareProfile {
            cpu_model: "AMD Ryzen 7".into(),
            cpu_vendor: CpuVendor::Amd,
            cpu_cores: 8,
            isa_level: IsaLevel::X86_64V3,
            gpus: vec![GpuVendor::Amd, GpuVendor::Nvidia],
            total_ram_mib: 16384,
            has_battery: true,
            storage_devices: vec![],
        };
        let cmds = build_setup_commands(&[BundleId::Gaming, BundleId::Daily], true, true, &hw);
        assert_eq!(cmds.len(), 3);
        let pac = cmds[0].display_line();
        assert!(pac.contains("steam"));
        assert!(pac.contains("lib32-nvidia-utils"));
        assert!(pac.contains("lib32-vulkan-radeon"));
        assert!(pac.contains("firefox"));
        assert!(cmds[1].display_line().contains("flathub"));

        let runner = DryRunRunner::new();
        let count = execute_setup_streaming(&runner, &cmds, &mut |_pct, _line| {}).unwrap();
        assert_eq!(count, 3);
    }
}
