# AchrustOS

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-E85D2A.svg)](LICENSE)

**Arch Linux base + Hybrid Rust Kernel Isolation + Btrfs Transactional Snapshots + KDE Plasma 6 (Obsidian + Rust Amber/Cyan) + Full Rust System Suite.**

AchrustOS combines the rolling-release ecosystem and performance of Arch Linux with deep Rust engineering across both **Ring 0** (*Rust-for-Linux* `CONFIG_RUST=y`, zero-`unsafe` `achrust_guard.ko`, Aya eBPF LSM verifier sandbox) and **Ring 3** (*microkernel-inspired subsystem offloading* via `sched_ext` CPU schedulers and `achrust-ublk` userspace block drivers), paired with a cohesive KDE Plasma 6 desktop and native Rust + Slint system applications.

## Monorepo Layout

| Path | Responsibility |
| :--- | :--- |
| `docs/ARCHITECTURE.md` | Full technical design: 4-ring Hybrid Rust Isolation, Btrfs subvolumes, transactional updates, KDE Plasma 6 design tokens |
| `crates/achrust-core` | Shared pure-Rust OS library (hardware probing, streaming exec with redacted stdin, Btrfs engine, Ring 0/Ring 3 isolation audit, sysctl/zram, ALPM DB) |
| `crates/achrust-installer` | Custom Rust + Slint GUI/CLI OS installer with live streaming logs, progress bar, input validation, LUKS2 + Btrfs subvolumes, `blkid` UUID fstab/Limine generation, `mkinitcpio` & baseline snapshot |
| `crates/achrust-updater` | Transactional Btrfs snapshot-before-update manager & rollback center with live streaming logs, atomic `/boot/limine.conf` updates, and automatic Btrfs rollback on upgrade failure |
| `crates/achrust-hw` | Hardware optimization & isolation daemon (`achrust-hwd`): zram, CPU EPP, I/O schedulers, `sched_ext` lifecycle |
| `crates/achrust-control` | Unified Rust + Slint Control Center for hardware profiles, Rust isolation score & `/dev/achrust_guard` telemetry |
| `kernel/linux-achrust` | Custom Arch `PKGBUILD` & Kconfig fragment (`CONFIG_RUST=y`, `SCHED_CLASS_EXT`, `BLK_DEV_UBLK`, `BPF_LSM`, ThinLTO, x86-64-v3) |
| `kernel/rust-modules/achrust_guard` | Zero-`unsafe` Ring 0 Rust-for-Linux kernel module exposing `/dev/achrust_guard` telemetry + DKMS recipe |
| `kernel/userspace-isolation/achrust-ebpf-common` | Shared `#![no_std]` `#[repr(C)]` BPF map ABI and verifier-safe path prefix matcher |
| `kernel/userspace-isolation/achrust-ebpf-lsm` | Pure-Rust Aya eBPF LSM program (`bpfel-unknown-none`) protecting `/.snapshots`, `/boot/limine.conf`, `/etc/sudoers`, and dynamic module loading |
| `kernel/userspace-isolation/achrust-ebpf-guard` | Ring 3 eBPF policy compiler, LSM decision simulator, and pure-Rust `EM_BPF` ELF verifier |
| `kernel/userspace-isolation/achrust-ublk` | Ring 3 crash-isolated Rust `ublk` userspace block driver implementing Linux `ublk_cmd.h` ABI + per-4KiB integrity checksum backend |
| `kernel/userspace-isolation/scx-achrust` | Supervisor for Ring 3 `sched_ext` Rust CPU schedulers (`scx_lavd`, `scx_bpfland`, `scx_rusty`) with automatic EEVDF fallback |
| `iso/` | Reproducible Archiso profile with full KDE Plasma 6 Obsidian Global Theme, 4K SVG wallpaper, Kvantum, SDDM Qt6 QML theme, Plymouth boot splash, Alacritty/Starship configs, and Pragmatic Rust userland |
| `packaging/` | Arch `PKGBUILD` recipes for `achrust-core-tools` and `achrust-kde-theme` |
| `.github/workflows/` | Automated CI (`ci.yml`), Aya `bpfel-unknown-none` verification (`ebpf-lsm.yml`), and Arch ISO + `linux-achrust` + headless QEMU UEFI smoke-test pipeline (`build-release-iso.yml`) |

## Quick Start

```bash
# 1. Run full workspace tests, asset validation & dry-run CLI smoke tests
./scripts/check-all.sh

# 2. Preview hardware audit, Ring 0/3 isolation score, eBPF simulation & ublk benchmark
cargo run -p achrust-hw -- status
cargo run -p achrust-ebpf-guard -- simulate --path /.snapshots/pre-1 --write true --uid 1000
cargo run -p achrust-ublk -- bench --size-mib 16 --ops 256 --verify-integrity true

# 3. Preview dry-run installation plan (no disk writes)
cargo run -p achrust-installer -- --headless --dry-run true --disk /dev/vda --hostname achrust --username dev

# 4. Launch Rust + Slint GUI apps (Wayland / X11)
cargo run -p achrust-installer
cargo run -p achrust-updater -- --gui
cargo run -p achrust-control

# 5. Build bootable Arch Linux ISO (native on Arch or containerized on Debian/Ubuntu)
./scripts/build-iso.sh

# 6. Boot ISO in QEMU with UEFI (OVMF) or run headless serial smoke test
./scripts/test-qemu.sh
./scripts/smoke-test-qemu.sh
```

## License

AchrustOS userspace applications, core libraries, Ring 3 isolation daemons, eBPF LSM programs, KDE Plasma 6 / SDDM / Plymouth themes, scripts, and packaging recipes are licensed under the **GNU General Public License v3.0 (`GPL-3.0-only`)** — see [LICENSE](LICENSE).

Linux kernel packaging (`kernel/linux-achrust/`) and the out-of-tree Linux kernel module (`kernel/rust-modules/achrust_guard/`) follow upstream Linux kernel licensing (**`GPL-2.0-only`**).
