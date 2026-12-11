// SPDX-License-Identifier: GPL-3.0-only
//! Installation plan generator, validator, config stager, and live streaming executor for AchrustOS.
//!
//! Supports full-disk wipe OR non-destructive Manual Dual-Boot (preserving existing
//! Windows/Linux EFI partitions), LUKS2 argon2id encryption, Btrfs subvolumes,
//! NVIDIA Wayland KMS / Hybrid PRIME auto-tuning, and UEFI Secure Boot via `sbctl`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use achrust_core::btrfs::{self, generate_fstab, generate_limine_config_with_options};
use achrust_core::exec::{CommandRunner, CommandSpec, StreamLine};
use achrust_core::hardware::HardwareProfile;
use achrust_core::sysctl::{
    PerformanceProfile, generate_io_scheduler_udev_rules, generate_sysctl_config,
    generate_zram_config,
};
use achrust_core::{AchrustError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallConfig {
    pub disk: String,
    /// When true, preserves existing partition table & EFI partition (Dual-Boot safe).
    pub manual_dual_boot: bool,
    /// Existing EFI partition (used only when `manual_dual_boot == true`, e.g. `/dev/nvme0n1p1`).
    pub efi_partition: String,
    /// Target Linux root partition (used only when `manual_dual_boot == true`, e.g. `/dev/nvme0n1p5`).
    pub root_partition: String,
    pub hostname: String,
    pub username: String,
    pub password: String,
    pub timezone: String,
    pub enable_luks: bool,
    pub luks_passphrase: String,
    pub enable_secure_boot: bool,
    pub enable_rust_kernel: bool,
    pub enable_scx: bool,
    pub enable_guarded_uutils: bool,
    pub dry_run: bool,
}

impl InstallConfig {
    /// Validates user inputs before any destructive partitioning or LUKS operation.
    pub fn validate(&self) -> Result<()> {
        validate_dev_path(&self.disk, "target disk")?;

        if self.manual_dual_boot {
            validate_dev_path(&self.efi_partition, "EFI partition")?;
            validate_dev_path(&self.root_partition, "root partition")?;
            if self.efi_partition == self.root_partition {
                return Err(AchrustError::InvalidConfig(
                    "dual-boot EFI partition and root partition cannot be the same device".into(),
                ));
            }
        }

        if self.hostname.is_empty()
            || self.hostname.len() > 63
            || self.hostname.starts_with('-')
            || self.hostname.ends_with('-')
            || !self
                .hostname
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(AchrustError::InvalidConfig(format!(
                "invalid hostname `{}` (RFC-1123 alphanumeric and `-` only)",
                self.hostname
            )));
        }

        let mut uchars = self.username.chars();
        let valid_user = match uchars.next() {
            Some(first) => {
                (first.is_ascii_lowercase() || first == '_')
                    && uchars.all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
                    })
            }
            None => false,
        };
        if !valid_user || self.username == "root" || self.username.len() > 32 {
            return Err(AchrustError::InvalidConfig(format!(
                "invalid username `{}` (lowercase POSIX identifier, not `root`)",
                self.username
            )));
        }

        if self.timezone.is_empty()
            || self.timezone.contains("..")
            || self.timezone.starts_with('/')
            || self.timezone.chars().any(char::is_whitespace)
        {
            return Err(AchrustError::InvalidConfig(format!(
                "invalid timezone `{}` (expected e.g. `Asia/Ho_Chi_Minh`)",
                self.timezone
            )));
        }

        if !self.dry_run {
            if self.password.is_empty() {
                return Err(AchrustError::InvalidConfig(
                    "user password is required for live installation".into(),
                ));
            }
            if self.enable_luks && self.luks_passphrase.len() < 8 {
                return Err(AchrustError::InvalidConfig(
                    "LUKS2 passphrase must be at least 8 characters for live installation".into(),
                ));
            }
        }

        Ok(())
    }
}

fn validate_dev_path(path: &str, label: &str) -> Result<()> {
    if !path.starts_with("/dev/")
        || path.len() < 7
        || path.contains("..")
        || path.chars().any(char::is_whitespace)
    {
        return Err(AchrustError::InvalidConfig(format!(
            "invalid {label} path `{path}` (must be a clean `/dev/...` block device)"
        )));
    }
    Ok(())
}

/// Real-time progress update emitted while executing an [`InstallPlan`].
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InstallProgress {
    pub step_index: usize,
    pub total_steps: usize,
    pub percent: f32,
    pub phase: String,
    pub log_line: String,
    pub is_stderr: bool,
}

#[derive(Debug, Clone)]
pub enum InstallAction {
    Command(CommandSpec),
    WriteFile {
        target_path: String,
        content: String,
        mode: u32,
    },
    WriteResolvedBootAndFstab {
        efi_part: String,
        root_part: String,
        btrfs_dev: String,
        is_ssd: bool,
        enable_luks: bool,
        kernel_pkg: String,
        extra_cmdline: String,
    },
}

#[derive(Debug, Clone)]
pub struct InstallStep {
    pub phase: String,
    pub description: String,
    pub action: InstallAction,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InstallPlan {
    pub packages: Vec<String>,
    pub steps: Vec<InstallStep>,
    pub commands: Vec<CommandSpec>,
    pub fstab_preview: String,
    pub limine_preview: String,
    pub sysctl_preview: String,
    pub zram_preview: String,
    pub udev_io_preview: String,
    pub mkinitcpio_preview: String,
}

impl InstallPlan {
    /// Generates a complete, auditable AchrustOS installation plan tailored to detected hardware.
    pub fn build(cfg: &InstallConfig, hw: &HardwareProfile) -> Self {
        let is_ssd = hw
            .storage_devices
            .iter()
            .find(|d| d.path == cfg.disk)
            .map(|d| !d.rotational)
            .unwrap_or_else(|| hw.has_ssd());

        let (efi_part, root_part) = if cfg.manual_dual_boot {
            (cfg.efi_partition.clone(), cfg.root_partition.clone())
        } else {
            partition_paths(&cfg.disk)
        };

        let kernel_pkg = if cfg.enable_rust_kernel {
            "linux-achrust"
        } else {
            "linux"
        };
        let extra_cmdline = hw.kernel_cmdline_extras().join(" ");

        let mut packages: Vec<String> = vec![
            "base",
            kernel_pkg,
            "linux-firmware",
            "sof-firmware",
            "wireless-regdb",
            "btrfs-progs",
            "bpf",
            "limine",
            "efibootmgr",
            "networkmanager",
            "bluez",
            "bluez-utils",
            "pipewire",
            "pipewire-pulse",
            "wireplumber",
            "zram-generator",
            "flatpak",
            // KDE Plasma 6 desktop
            "plasma-desktop",
            "plasma-workspace",
            "plasma-nm",
            "plasma-pa",
            "plasma-systemmonitor",
            "polkit-kde-agent",
            "kscreen",
            "kio-extras",
            "sddm",
            "sddm-kcm",
            "qt6-svg",
            "breeze",
            "dolphin",
            "konsole",
            "kate",
            "ark",
            "spectacle",
            "xdg-desktop-portal-kde",
            "kvantum",
            "plymouth",
            "inter-font",
            "ttf-jetbrains-mono-nerd",
            // Pragmatic Full-Rust Userland (+ sudo compatibility)
            "sudo",
            "sudo-rs",
            "ntpd-rs",
            "alacritty",
            "eza",
            "bat",
            "ripgrep",
            "fd",
            "zoxide",
            "starship",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        if cfg.enable_rust_kernel {
            packages.push("linux-achrust-headers".into());
        } else if hw.has_nvidia() {
            packages.push("linux-headers".into());
        }
        if cfg.enable_secure_boot {
            packages.push("sbctl".into());
        }
        if local_repo_has_package(Path::new("/opt/achrust-repo"), "achrust-core-tools-") {
            packages.push("achrust-core-tools".into());
        }
        if local_repo_has_package(Path::new("/opt/achrust-repo"), "achrust-kde-theme-") {
            packages.push("achrust-kde-theme".into());
        }
        if cfg.enable_scx {
            packages.push("scx-scheds".into());
        }
        if cfg.enable_guarded_uutils {
            packages.push("uutils-coreutils".into());
        }
        if cfg.enable_luks {
            packages.push("cryptsetup".into());
        }
        if let Some(ucode) = hw.microcode_package() {
            packages.push(ucode.into());
        }
        for gpu_pkg in hw.gpu_packages() {
            packages.push(gpu_pkg.into());
        }

        let sysctl_preview = generate_sysctl_config(PerformanceProfile::Balanced, hw);
        let zram_preview = generate_zram_config(hw);
        let udev_io_preview = generate_io_scheduler_udev_rules().to_string();
        let mkinitcpio_preview = generate_mkinitcpio_conf(cfg.enable_luks, hw.has_nvidia());

        let mut steps = Vec::new();
        let mut push_cmd = |phase: &str, desc: &str, spec: CommandSpec| {
            steps.push(InstallStep {
                phase: phase.to_string(),
                description: desc.to_string(),
                action: InstallAction::Command(spec),
            });
        };

        // 1. Partitioning (Erase whole disk OR preserve existing OS/EFI in Dual-Boot mode)
        if !cfg.manual_dual_boot {
            push_cmd(
                "Partitioning",
                "Wipe existing GPT/MBR partition table",
                CommandSpec::new("sgdisk", ["--zap-all", &cfg.disk]),
            );
            push_cmd(
                "Partitioning",
                "Create 1 GiB EFI System Partition",
                CommandSpec::new(
                    "sgdisk",
                    [
                        "-n",
                        "1:0:+1024M",
                        "-t",
                        "1:ef00",
                        "-c",
                        "1:ACHRUST_EFI",
                        &cfg.disk,
                    ],
                ),
            );
            push_cmd(
                "Partitioning",
                "Create Linux Root Partition",
                CommandSpec::new(
                    "sgdisk",
                    [
                        "-n",
                        "2:0:0",
                        "-t",
                        "2:8304",
                        "-c",
                        "2:ACHRUST_ROOT",
                        &cfg.disk,
                    ],
                ),
            );
            push_cmd(
                "Partitioning",
                "Notify kernel of updated partition table",
                CommandSpec::new("partprobe", [&cfg.disk]),
            );
            push_cmd(
                "Formatting",
                "Format EFI System Partition (FAT32)",
                CommandSpec::new("mkfs.fat", ["-F", "32", "-n", "ACHRUST_EFI", &efi_part]),
            );
        } else {
            push_cmd(
                "Dual-Boot Verify",
                "Verify existing EFI System Partition without formatting (preserves Windows/other OS)",
                CommandSpec::new("blkid", [&efi_part]),
            );
        }

        // 2. Optional LUKS2 container on target root partition
        let btrfs_dev = if cfg.enable_luks {
            let pass_payload = format!("{}\n", cfg.luks_passphrase);
            push_cmd(
                "Encryption (LUKS2)",
                "Initialize LUKS2 argon2id volume",
                CommandSpec::new(
                    "cryptsetup",
                    [
                        "luksFormat",
                        "--batch-mode",
                        "--type",
                        "luks2",
                        "--pbkdf",
                        "argon2id",
                        "--cipher",
                        "aes-xts-plain64",
                        "--key-size",
                        "512",
                        "--key-file=-",
                        &root_part,
                    ],
                )
                .with_stdin(pass_payload.clone()),
            );
            push_cmd(
                "Encryption (LUKS2)",
                "Unlock LUKS2 root container as /dev/mapper/achrust-root",
                CommandSpec::new(
                    "cryptsetup",
                    ["open", "--key-file=-", &root_part, "achrust-root"],
                )
                .with_stdin(pass_payload),
            );
            "/dev/mapper/achrust-root".to_string()
        } else {
            root_part.clone()
        };

        // 3. Create Btrfs filesystem & AchrustOS subvolume layout
        push_cmd(
            "Btrfs Layout",
            "Format target root volume with Btrfs",
            CommandSpec::new("mkfs.btrfs", ["-f", "-L", "ACHRUST_ROOT", &btrfs_dev]),
        );
        push_cmd(
            "Btrfs Layout",
            "Mount top-level Btrfs volume",
            CommandSpec::new("mount", [&btrfs_dev, "/mnt"]),
        );
        for cmd in btrfs::create_subvolumes_commands("/mnt", is_ssd) {
            push_cmd("Btrfs Layout", "Create Btrfs subvolume", cmd);
        }
        push_cmd(
            "Btrfs Layout",
            "Unmount top-level Btrfs volume",
            CommandSpec::new("umount", ["/mnt"]),
        );

        // 4. Mount subvolumes & EFI
        let subvols = btrfs::default_subvolumes(is_ssd);
        let root_sub = &subvols[0];
        push_cmd(
            "Mounting",
            "Mount @ root subvolume",
            CommandSpec::new(
                "mount",
                [
                    "-o",
                    &format!("{},subvol=/{}", root_sub.options, root_sub.name),
                    &btrfs_dev,
                    "/mnt",
                ],
            ),
        );
        for sub in subvols.iter().skip(1) {
            let target = format!("/mnt{}", sub.mountpoint);
            push_cmd(
                "Mounting",
                &format!("Create mountpoint {}", sub.mountpoint),
                CommandSpec::new("mkdir", ["-p", &target]),
            );
            push_cmd(
                "Mounting",
                &format!("Mount {} -> {}", sub.name, sub.mountpoint),
                CommandSpec::new(
                    "mount",
                    [
                        "-o",
                        &format!("{},subvol=/{}", sub.options, sub.name),
                        &btrfs_dev,
                        &target,
                    ],
                ),
            );
        }
        push_cmd(
            "Mounting",
            "Create /mnt/boot mountpoint",
            CommandSpec::new("mkdir", ["-p", "/mnt/boot"]),
        );
        push_cmd(
            "Mounting",
            "Mount EFI System Partition at /mnt/boot",
            CommandSpec::new("mount", [&efi_part, "/mnt/boot"]),
        );

        // 5. Pacstrap base + KDE Plasma 6 + Pragmatic Rust userland
        let mut pacstrap_args = vec!["-K".to_string(), "/mnt".to_string()];
        pacstrap_args.extend(packages.iter().cloned());
        push_cmd(
            "Pacstrap",
            "Install Arch base, kernel, KDE Plasma 6, and Rust userland",
            CommandSpec::new("pacstrap", pacstrap_args),
        );

        // 6. Stage system configuration files directly into /mnt
        let mut push_file =
            |phase: &str, desc: &str, target_path: &str, content: String, mode: u32| {
                steps.push(InstallStep {
                    phase: phase.to_string(),
                    description: desc.to_string(),
                    action: InstallAction::WriteFile {
                        target_path: target_path.to_string(),
                        content,
                        mode,
                    },
                });
            };

        push_file(
            "System Config",
            "Write /etc/hostname",
            "/mnt/etc/hostname",
            format!("{}\n", cfg.hostname),
            0o644,
        );
        push_file(
            "System Config",
            "Enable en_US.UTF-8 locale",
            "/mnt/etc/locale.gen",
            "en_US.UTF-8 UTF-8\n".into(),
            0o644,
        );
        push_file(
            "System Config",
            "Write /etc/locale.conf",
            "/mnt/etc/locale.conf",
            "LANG=en_US.UTF-8\n".into(),
            0o644,
        );
        push_file(
            "System Config",
            "Write /etc/mkinitcpio.conf (btrfs, plymouth, optional encrypt/nvidia)",
            "/mnt/etc/mkinitcpio.conf",
            mkinitcpio_preview.clone(),
            0o644,
        );
        push_file(
            "Hardware Tuning",
            "Write /etc/sysctl.d/99-achrust.conf",
            "/mnt/etc/sysctl.d/99-achrust.conf",
            sysctl_preview.clone(),
            0o644,
        );
        push_file(
            "Hardware Tuning",
            "Write /etc/systemd/zram-generator.conf",
            "/mnt/etc/systemd/zram-generator.conf",
            zram_preview.clone(),
            0o644,
        );
        push_file(
            "Hardware Tuning",
            "Write /etc/udev/rules.d/60-achrust-ioschedulers.rules",
            "/mnt/etc/udev/rules.d/60-achrust-ioschedulers.rules",
            udev_io_preview.clone(),
            0o644,
        );
        push_file(
            "Security",
            "Grant wheel group sudo/sudo-rs privilege",
            "/mnt/etc/sudoers.d/10-achrust-wheel",
            "%wheel ALL=(ALL:ALL) ALL\n".into(),
            0o440,
        );
        push_file(
            "Package Repository",
            "Configure online [achrust] rolling package mirrorlist",
            "/mnt/etc/pacman.d/achrust-mirrorlist",
            "# AchrustOS Official Rolling Repository (GitHub Pages)\nServer = https://locshadowvn.github.io/AchrustOS/repo/$arch\n".into(),
            0o644,
        );

        // Resolve real UUIDs via blkid and write /mnt/etc/fstab + /mnt/boot/limine.conf
        steps.push(InstallStep {
            phase: "Bootloader & fstab".to_string(),
            description: "Resolve partition UUIDs and write /etc/fstab + /boot/limine.conf"
                .to_string(),
            action: InstallAction::WriteResolvedBootAndFstab {
                efi_part: efi_part.clone(),
                root_part: root_part.clone(),
                btrfs_dev: btrfs_dev.clone(),
                is_ssd,
                enable_luks: cfg.enable_luks,
                kernel_pkg: kernel_pkg.to_string(),
                extra_cmdline: extra_cmdline.clone(),
            },
        });

        // 7. Chroot finalization: timezone, locale-gen, user + chpasswd, services, initramfs, Limine UEFI, optional Secure Boot
        let mut push_cmd = |phase: &str, desc: &str, spec: CommandSpec| {
            steps.push(InstallStep {
                phase: phase.to_string(),
                description: desc.to_string(),
                action: InstallAction::Command(spec),
            });
        };
        push_cmd(
            "Chroot Setup",
            "Configure timezone symlink",
            CommandSpec::new(
                "arch-chroot",
                [
                    "/mnt",
                    "ln",
                    "-sf",
                    &format!("/usr/share/zoneinfo/{}", cfg.timezone),
                    "/etc/localtime",
                ],
            ),
        );
        push_cmd(
            "Chroot Setup",
            "Generate system locales",
            CommandSpec::new("arch-chroot", ["/mnt", "locale-gen"]),
        );
        push_cmd(
            "Chroot Setup",
            "Create primary user in wheel/video/audio/storage groups",
            CommandSpec::new(
                "arch-chroot",
                [
                    "/mnt",
                    "useradd",
                    "-m",
                    "-G",
                    "wheel,video,audio,storage",
                    "-s",
                    "/bin/bash",
                    &cfg.username,
                ],
            ),
        );
        push_cmd(
            "Chroot Setup",
            "Set primary user password via redacted stdin",
            CommandSpec::new("arch-chroot", ["/mnt", "chpasswd"])
                .with_stdin(format!("{}:{}\n", cfg.username, cfg.password)),
        );

        let mut services = vec![
            "/mnt",
            "systemctl",
            "enable",
            "NetworkManager",
            "bluetooth",
            "sddm",
            "ntpd-rs",
            "achrust-hwd",
            "achrust-scx",
            "achrust-ublk",
            "achrust-ebpf-guard",
            "achrust-updater-check.timer",
        ];
        if hw.is_hybrid_gpu() {
            services.push("switcheroo-control");
        }
        push_cmd(
            "Chroot Setup",
            "Enable NetworkManager, Bluetooth, SDDM, ntpd-rs, and AchrustOS Rust daemons",
            CommandSpec::new("arch-chroot", services),
        );
        push_cmd(
            "Bootloader & Initramfs",
            "Build initramfs images with mkinitcpio -P",
            CommandSpec::new("arch-chroot", ["/mnt", "mkinitcpio", "-P"]),
        );

        // Install Limine into dedicated `/EFI/ACHRUST/BOOTX64.EFI` (Dual-Boot safe — never clobbers Windows)
        let efi_dir = "/mnt/boot/EFI/ACHRUST";
        let efi_bin = "/mnt/boot/EFI/ACHRUST/BOOTX64.EFI";
        let efi_loader = "/EFI/ACHRUST/BOOTX64.EFI";
        let efi_part_num = extract_partition_number(&efi_part).unwrap_or_else(|| "1".to_string());

        push_cmd(
            "Bootloader & Initramfs",
            "Create dedicated /boot/EFI/ACHRUST directory (Dual-Boot safe)",
            CommandSpec::new("mkdir", ["-p", efi_dir]),
        );
        push_cmd(
            "Bootloader & Initramfs",
            "Copy Limine UEFI bootloader into /boot/EFI/ACHRUST/BOOTX64.EFI",
            CommandSpec::new("cp", ["/mnt/usr/share/limine/BOOTX64.EFI", efi_bin]),
        );
        if !cfg.manual_dual_boot {
            push_cmd(
                "Bootloader & Initramfs",
                "Also install UEFI fallback /boot/EFI/BOOT/BOOTX64.EFI",
                CommandSpec::new("mkdir", ["-p", "/mnt/boot/EFI/BOOT"]),
            );
            push_cmd(
                "Bootloader & Initramfs",
                "Copy UEFI fallback binary",
                CommandSpec::new(
                    "cp",
                    [
                        "/mnt/usr/share/limine/BOOTX64.EFI",
                        "/mnt/boot/EFI/BOOT/BOOTX64.EFI",
                    ],
                ),
            );
        }
        push_cmd(
            "Bootloader & Initramfs",
            "Register AchrustOS UEFI boot entry",
            CommandSpec::new(
                "efibootmgr",
                [
                    "--create",
                    "--disk",
                    &cfg.disk,
                    "--part",
                    &efi_part_num,
                    "--label",
                    "AchrustOS (Limine)",
                    "--loader",
                    efi_loader,
                ],
            ),
        );

        if cfg.enable_secure_boot {
            push_cmd(
                "Secure Boot (sbctl)",
                "Create custom UEFI Secure Boot keys via sbctl",
                CommandSpec::new("arch-chroot", ["/mnt", "sbctl", "create-keys"]),
            );
            push_cmd(
                "Secure Boot (sbctl)",
                "Sign Limine UEFI binary for Secure Boot",
                CommandSpec::new(
                    "arch-chroot",
                    [
                        "/mnt",
                        "sbctl",
                        "sign",
                        "-s",
                        "/boot/EFI/ACHRUST/BOOTX64.EFI",
                    ],
                ),
            );
            push_cmd(
                "Secure Boot (sbctl)",
                "Sign Linux kernel image for Secure Boot",
                CommandSpec::new(
                    "arch-chroot",
                    [
                        "/mnt",
                        "sbctl",
                        "sign",
                        "-s",
                        &format!("/boot/vmlinuz-{kernel_pkg}"),
                    ],
                ),
            );
        }

        push_cmd(
            "Baseline Snapshot",
            "Create initial read-only Btrfs recovery snapshot",
            CommandSpec::new(
                "btrfs",
                [
                    "subvolume",
                    "snapshot",
                    "-r",
                    "/mnt",
                    "/mnt/.snapshots/initial-install",
                ],
            ),
        );

        let commands: Vec<CommandSpec> = steps
            .iter()
            .filter_map(|s| match &s.action {
                InstallAction::Command(c) => Some(c.clone()),
                _ => None,
            })
            .collect();

        let fstab_preview = generate_fstab("<ROOT-UUID>", "<EFI-UUID>", is_ssd);
        let limine_preview = generate_limine_config_with_options(
            "<ROOT-UUID>",
            cfg.enable_luks.then_some("<LUKS-UUID>"),
            kernel_pkg,
            &extra_cmdline,
            &[],
            5,
        );

        Self {
            packages,
            steps,
            commands,
            fstab_preview,
            limine_preview,
            sysctl_preview,
            zram_preview,
            udev_io_preview,
            mkinitcpio_preview,
        }
    }

    #[allow(dead_code)]
    pub fn execute(&self, runner: &dyn CommandRunner) -> Result<()> {
        let mut sink = |_ev: InstallProgress| {};
        self.execute_streaming(runner, true, &mut sink)?;
        Ok(())
    }

    /// Executes every step in sequence, streaming stdout/stderr lines and progress percentages.
    pub fn execute_streaming(
        &self,
        runner: &dyn CommandRunner,
        dry_run: bool,
        on_event: &mut dyn FnMut(InstallProgress),
    ) -> Result<usize> {
        let total = self.steps.len().max(1);
        let mut executed = 0usize;

        for (idx, step) in self.steps.iter().enumerate() {
            let pct = ((idx as f32) / (total as f32)) * 100.0;
            on_event(InstallProgress {
                step_index: idx + 1,
                total_steps: total,
                percent: pct,
                phase: step.phase.clone(),
                log_line: format!(
                    "[{:02}/{:02}] [{}] {}",
                    idx + 1,
                    total,
                    step.phase,
                    step.description
                ),
                is_stderr: false,
            });

            match &step.action {
                InstallAction::Command(spec) => {
                    let phase = step.phase.clone();
                    let mut stream_cb = |sl: StreamLine| {
                        on_event(InstallProgress {
                            step_index: idx + 1,
                            total_steps: total,
                            percent: pct,
                            phase: phase.clone(),
                            log_line: format!("    {}", sl.line),
                            is_stderr: sl.is_stderr,
                        });
                    };
                    runner.run_streaming(spec, &mut stream_cb)?;
                }
                InstallAction::WriteFile {
                    target_path,
                    content,
                    mode,
                } => {
                    if dry_run {
                        on_event(InstallProgress {
                            step_index: idx + 1,
                            total_steps: total,
                            percent: pct,
                            phase: step.phase.clone(),
                            log_line: format!(
                                "    [dry-run] stage file {target_path} ({} bytes, mode {:o})",
                                content.len(),
                                mode
                            ),
                            is_stderr: false,
                        });
                    } else {
                        write_staged_file(Path::new(target_path), content, *mode)?;
                        on_event(InstallProgress {
                            step_index: idx + 1,
                            total_steps: total,
                            percent: pct,
                            phase: step.phase.clone(),
                            log_line: format!(
                                "    wrote {target_path} ({} bytes, mode {:o})",
                                content.len(),
                                mode
                            ),
                            is_stderr: false,
                        });
                    }
                }
                InstallAction::WriteResolvedBootAndFstab {
                    efi_part,
                    root_part,
                    btrfs_dev,
                    is_ssd,
                    enable_luks,
                    kernel_pkg,
                    extra_cmdline,
                } => {
                    let efi_uuid = resolve_uuid(runner, efi_part, dry_run, "<EFI-UUID>")?;
                    let root_uuid = resolve_uuid(runner, btrfs_dev, dry_run, "<ROOT-UUID>")?;
                    let luks_uuid = if *enable_luks {
                        Some(resolve_uuid(runner, root_part, dry_run, "<LUKS-UUID>")?)
                    } else {
                        None
                    };

                    let fstab = generate_fstab(&root_uuid, &efi_uuid, *is_ssd);
                    let limine = generate_limine_config_with_options(
                        &root_uuid,
                        luks_uuid.as_deref(),
                        kernel_pkg,
                        extra_cmdline,
                        &[],
                        8,
                    );

                    if dry_run {
                        on_event(InstallProgress {
                            step_index: idx + 1,
                            total_steps: total,
                            percent: pct,
                            phase: step.phase.clone(),
                            log_line: format!(
                                "    [dry-run] resolved UUIDs -> stage /mnt/etc/fstab ({} B) & /mnt/boot/limine.conf ({} B)",
                                fstab.len(),
                                limine.len()
                            ),
                            is_stderr: false,
                        });
                    } else {
                        write_staged_file(Path::new("/mnt/etc/fstab"), &fstab, 0o644)?;
                        write_staged_file(Path::new("/mnt/boot/limine.conf"), &limine, 0o644)?;
                        on_event(InstallProgress {
                            step_index: idx + 1,
                            total_steps: total,
                            percent: pct,
                            phase: step.phase.clone(),
                            log_line: format!(
                                "    wrote /mnt/etc/fstab & /mnt/boot/limine.conf (root UUID={root_uuid}, efi UUID={efi_uuid})"
                            ),
                            is_stderr: false,
                        });
                    }
                }
            }
            executed += 1;
        }

        on_event(InstallProgress {
            step_index: total,
            total_steps: total,
            percent: 100.0,
            phase: "Complete".into(),
            log_line: format!("All {executed} installation steps finished cleanly."),
            is_stderr: false,
        });

        Ok(executed)
    }

    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "=== Packages ({}) ===\n{}\n\n",
            self.packages.len(),
            self.packages.join(", ")
        ));
        out.push_str(&format!("=== Execution Steps ({}) ===\n", self.steps.len()));
        for (i, s) in self.steps.iter().enumerate() {
            match &s.action {
                InstallAction::Command(c) => {
                    out.push_str(&format!(
                        "{:02}. [{}] {}\n",
                        i + 1,
                        s.phase,
                        c.display_line()
                    ));
                }
                InstallAction::WriteFile {
                    target_path, mode, ..
                } => {
                    out.push_str(&format!(
                        "{:02}. [{}] write {target_path} (mode {:o})\n",
                        i + 1,
                        s.phase,
                        mode
                    ));
                }
                InstallAction::WriteResolvedBootAndFstab { .. } => {
                    out.push_str(&format!(
                        "{:02}. [{}] blkid UUID lookup -> write /mnt/etc/fstab + /mnt/boot/limine.conf\n",
                        i + 1,
                        s.phase
                    ));
                }
            }
        }
        out.push_str("\n=== /etc/fstab (Btrfs) ===\n");
        out.push_str(&self.fstab_preview);
        out.push_str("\n=== /boot/limine.conf ===\n");
        out.push_str(&self.limine_preview);
        out.push_str("\n=== /etc/mkinitcpio.conf ===\n");
        out.push_str(&self.mkinitcpio_preview);
        out.push_str("\n=== /etc/sysctl.d/99-achrust.conf ===\n");
        out.push_str(&self.sysctl_preview);
        out
    }
}

fn generate_mkinitcpio_conf(enable_luks: bool, has_nvidia: bool) -> String {
    let modules = if has_nvidia {
        "MODULES=(btrfs nvidia nvidia_modeset nvidia_uvm nvidia_drm)"
    } else {
        "MODULES=(btrfs)"
    };
    let hooks = if enable_luks {
        "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block plymouth encrypt filesystems fsck)"
    } else {
        "HOOKS=(base udev autodetect microcode modconf kms keyboard keymap consolefont block plymouth filesystems fsck)"
    };
    format!(
        "# Generated by AchrustOS Installer\n\
         {modules}\n\
         BINARIES=(/usr/bin/btrfs)\n\
         FILES=()\n\
         {hooks}\n\
         COMPRESSION=\"zstd\"\n"
    )
}

fn extract_partition_number(part_path: &str) -> Option<String> {
    let digits: String = part_path
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

fn resolve_uuid(
    runner: &dyn CommandRunner,
    device: &str,
    dry_run: bool,
    fallback: &str,
) -> Result<String> {
    if dry_run {
        return Ok(fallback.to_string());
    }
    let out = runner.run(&CommandSpec::new(
        "blkid",
        ["-s", "UUID", "-o", "value", device],
    ))?;
    let trimmed = out.stdout.trim();
    if trimmed.is_empty() {
        return Err(AchrustError::InvalidConfig(format!(
            "blkid returned empty UUID for device `{device}`"
        )));
    }
    Ok(trimmed.to_string())
}

fn write_staged_file(path: &Path, content: &str, mode: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

pub fn local_repo_has_package(repo_dir: &Path, pkg_prefix: &str) -> bool {
    let Ok(entries) = fs::read_dir(repo_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        s.starts_with(pkg_prefix) && s.contains(".pkg.tar.")
    })
}

pub fn partition_paths(disk: &str) -> (String, String) {
    if disk.contains("nvme") || disk.contains("mmcblk") || disk.contains("loop") {
        (format!("{disk}p1"), format!("{disk}p2"))
    } else {
        (format!("{disk}1"), format!("{disk}2"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use achrust_core::exec::DryRunRunner;
    use achrust_core::hardware::{CpuVendor, GpuVendor, IsaLevel};

    fn sample_cfg(dry_run: bool) -> InstallConfig {
        InstallConfig {
            disk: "/dev/nvme0n1".into(),
            manual_dual_boot: false,
            efi_partition: "/dev/nvme0n1p1".into(),
            root_partition: "/dev/nvme0n1p5".into(),
            hostname: "achrust".into(),
            username: "loc".into(),
            password: "strongpassword".into(),
            timezone: "Asia/Ho_Chi_Minh".into(),
            enable_luks: true,
            luks_passphrase: "achrust-luks-secret".into(),
            enable_secure_boot: true,
            enable_rust_kernel: true,
            enable_scx: true,
            enable_guarded_uutils: true,
            dry_run,
        }
    }

    #[test]
    fn validates_config_and_rejects_unsafe_inputs() {
        assert!(sample_cfg(false).validate().is_ok());

        let mut bad_disk = sample_cfg(true);
        bad_disk.disk = "/etc/passwd".into();
        assert!(bad_disk.validate().is_err());

        let mut same_parts = sample_cfg(true);
        same_parts.manual_dual_boot = true;
        same_parts.efi_partition = "/dev/nvme0n1p1".into();
        same_parts.root_partition = "/dev/nvme0n1p1".into();
        assert!(same_parts.validate().is_err());

        let mut bad_user = sample_cfg(true);
        bad_user.username = "root".into();
        assert!(bad_user.validate().is_err());

        let mut short_luks = sample_cfg(false);
        short_luks.luks_passphrase = "short".into();
        assert!(short_luks.validate().is_err());
    }

    #[test]
    fn builds_dual_boot_secure_boot_and_nvidia_hybrid_plan() {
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
        let mut cfg = sample_cfg(true);
        cfg.manual_dual_boot = true;
        let plan = InstallPlan::build(&cfg, &hw);

        // Dual-boot MUST NOT wipe disk or reformat existing Windows EFI
        assert!(plan.commands.iter().all(|c| c.program != "sgdisk"));
        assert!(plan.commands.iter().all(|c| c.program != "mkfs.fat"));
        assert!(plan.packages.iter().any(|p| p == "sbctl"));
        assert!(plan.packages.iter().any(|p| p == "nvidia-prime"));
        assert!(plan.limine_preview.contains("nvidia_drm.modeset=1"));
        assert!(plan.limine_preview.contains("amd_pstate=active"));
        assert!(plan.mkinitcpio_preview.contains("nvidia_drm"));

        let runner = DryRunRunner::new();
        let mut events = Vec::new();
        let executed = plan
            .execute_streaming(&runner, true, &mut |ev| events.push(ev))
            .unwrap();
        assert_eq!(executed, plan.steps.len());
        assert_eq!(events.last().unwrap().percent, 100.0);
        assert!(
            runner
                .commands()
                .iter()
                .all(|c| !c.contains("achrust-luks-secret") && !c.contains("strongpassword"))
        );
    }
}
