# AchrustOS Technical Architecture

## 1. Design Goals

AchrustOS is an Arch Linux-based desktop operating system engineered around five core pillars:

1. **Hybrid Rust Kernel Isolation**: Mitigate classic Linux monolithic kernel failure modes (Ring 0 memory corruption panics, broad privilege blast radius, inflexible scheduling policy) by combining in-kernel **Rust-for-Linux** (`CONFIG_RUST=y`) with **microkernel-inspired Ring 3 Rust subsystem offloading** (`sched_ext`, `Aya` eBPF, `ublk`/FUSE).
2. **Btrfs-First Transactional Reliability**: Default Btrfs root filesystem with strict subvolume isolation (`@`, `@home`, `@log`, `@pkg`, `@snapshots`, `@var-tmp`), automatic pre/post-update snapshots, and bootloader-integrated rollback via Limine.
3. **Automatic Hardware Optimization**: Zero-config hardware introspection in Rust (`achrust-hwd`) driving CPU microcode, GPU driver selection, x86-64 microarchitecture awareness, zram compression, NVMe/SSD I/O schedulers, and dynamic `sched_ext` profiles.
4. **Pragmatic Full-Rust Userland**: Every AchrustOS-authored tool (Installer, Updater, Hardware Daemon, Control Center, Scheduler Supervisor, eBPF Guard) is written in Rust, paired with battle-tested Rust ecosystem replacements (`sudo-rs`, `paru`, `ntpd-rs`, `eza`, `bat`, `ripgrep`, `fd`, `zoxide`, `starship`, `alacritty`) and an opt-in compatibility-checked `uutils-coreutils` profile that never breaks Arch `PKGBUILD` scripts.
5. **Cohesive KDE Plasma 6 Aesthetics**: Refined KDE Plasma 6 desktop (Wayland-first, dark Obsidian + Rust Amber/Cyan palette, blur, floating dock, SDDM + Plymouth integration) paired with GPU-accelerated **Rust + Slint** system applications matching the exact visual tokens.

---

## 2. Hybrid Rust Isolation (Mitigating Monolithic Kernel Risks)

Linux is a monolithic kernel: drivers, filesystems, and core subsystems share Ring 0 address space. AchrustOS keeps 100% Arch Linux hardware and application compatibility while reducing monolithic risk across **four concentric rings**:

```
┌──────────────────────────────────────────────────────────────────────┐
│ Ring 3 — AchrustOS Rust Userland & System Apps                       │
│   achrust-installer | achrust-updater | achrust-control | KDE 6      │
│   sudo-rs | paru | ntpd-rs | uutils (guarded)                        │
├──────────────────────────────────────────────────────────────────────┤
│ Ring 3 — Offloaded Subsystems (Crash-Isolated, Microkernel-Style)    │
│   • scx-achrust (sched_ext Rust CPU scheduler -> safe EEVDF fallback)│
│   • ublk-rust (io_uring userspace block drivers, isolated memory)    │
│   • FUSE3 Rust filesystems (isolated from kernel VFS crashes)        │
├──────────────────────────────────────────────────────────────────────┤
│ Ring 0 Verifier Sandbox — Pure-Rust eBPF (Aya)                       │
│   • achrust-ebpf-guard: LSM policy hooks, syscall/IO/thermal probes  │
│   • Mathematically verified before load; cannot dereference wild ptrs│
├──────────────────────────────────────────────────────────────────────┤
│ Ring 0 Core — linux-achrust (CONFIG_RUST=y)                          │
│   • Rust-for-Linux modules (achrust_guard.ko, Rust PHY/DRM/NVMe)     │
│   • Compile-time ownership & bounds safety inside kernel space       │
│   • Minimal trusted C core (MM, VFS, Btrfs, io_uring, sched_ext ABI) │
└──────────────────────────────────────────────────────────────────────┘
```

### Why This Reduces Monolithic Failure Modes

| Classic Monolithic Problem | AchrustOS Rust Mitigation | Blast Radius on Fault |
| :--- | :--- | :--- |
| Memory-safety bugs in C drivers (~70% of kernel CVEs) | `CONFIG_RUST=y` + Rust-for-Linux modules (`achrust_guard`, Rust drivers) | Prevented at compile time |
| CPU scheduler bug causes full system lockup / kernel panic | `sched_ext` (`scx_lavd` / `scx_bpfland` / `scx_rusty` via `scx-achrust`) | Kernel watchdog auto-ejects scheduler and falls back to EEVDF live |
| Block / storage parser vulnerability crashes kernel | `CONFIG_BLK_DEV_UBLK=y` + Rust `io_uring` userspace drivers | Userspace process restarts without kernel panic |
| Security monitoring / tracing modules destabilize Ring 0 | Pure-Rust `Aya` eBPF (`CONFIG_BPF_LSM=y`) | Verified bounded loops & memory access before attach |
| Privileged userspace C bugs (`sudo`, NTP, coreutils) | `sudo-rs`, `ntpd-rs`, Rust system daemons & guarded `uutils` | Memory-safe Ring 3 execution |

---

## 3. Default Btrfs Subvolume & Bootloader Layout

Default GPT partitioning created by `achrust-installer`:

| Partition | Type | Size | Mountpoint | Notes |
| :--- | :--- | :--- | :--- | :--- |
| `p1` | EFI System (`EF00`) | 1 GiB (FAT32) | `/boot` | Holds Limine bootloader, kernels, initramfs, and snapshot boot entries |
| `p2` | Linux Root (`8304`) | Remaining | `/` (via Btrfs subvols) | Optional LUKS2 (`argon2id`, `aes-xts-plain64`) -> Btrfs |

### Btrfs Subvolume Topology

| Subvolume | Mountpoint | Mount Options | Included in Root Snapshot? |
| :--- | :--- | :--- | :--- |
| `@` | `/` | `rw,noatime,compress=zstd:3,ssd,discard=async,space_cache=v2` | **Yes (source)** |
| `@home` | `/home` | `rw,noatime,compress=zstd:3,ssd,discard=async,space_cache=v2` | No (preserved on rollback) |
| `@snapshots` | `/.snapshots` | `rw,noatime,compress=zstd:3,ssd,discard=async,space_cache=v2` | No (stores read-only snapshots) |
| `@log` | `/var/log` | `rw,noatime,compress=zstd:3,ssd,discard=async,space_cache=v2` | No (preserves crash logs) |
| `@pkg` | `/var/cache/pacman/pkg` | `rw,noatime,nodatacow,space_cache=v2` | No (prevents snapshot bloat) |
| `@var-tmp` | `/var/tmp` | `rw,noatime,compress=zstd:1,space_cache=v2` | No |

*Note*: On rotational HDDs (`rotational == 1`), `achrust-core` automatically drops `ssd,discard=async` and enables `autodefrag`.

---

## 4. Transactional Update & Rollback Flow (`achrust-updater`)

1. **Pre-Flight Check**: Verifies Btrfs root mount, free space (>= 2 GiB), battery/AC status, and reads local ALPM database (`/var/lib/pacman/local`).
2. **Pre-Snapshot**: Creates read-only snapshot `/.snapshots/pre-<timestamp>-upgrade` of `@`.
3. **Sync & Upgrade**: Executes `pacman -Syu` (and optional `paru -Sua` for AUR).
4. **Post-Snapshot & Boot Entry Sync**: Creates `/.snapshots/post-<timestamp>-upgrade`, regenerates Limine Btrfs snapshot boot entries, and prunes snapshots beyond retention policy (default: keep last 10).
5. **Instant Rollback**: Either select a snapshot from Limine at boot or run `achrust-updater rollback <id>` (which promotes a writable clone of the chosen snapshot to `@` and archives the broken root as `@broken-<timestamp>`).

---

## 5. Visual Identity & UI Tokens (KDE Plasma 6 + Rust/Slint)

Both KDE Plasma 6 (`kdeglobals`, `kwinrc`, SDDM) and all Slint apps share one cohesive **Achrust Obsidian** palette:

| Token | Hex | Usage |
| :--- | :--- | :--- |
| `bg-base` | `#0F1117` | Main window / Plasma panel backdrop |
| `bg-surface` | `#161B26` | Cards, sidebars, elevated containers |
| `bg-elevated` | `#1E2534` | Interactive controls, hover states |
| `border-subtle` | `#2A3347` | Hairline 1px borders |
| `accent-rust` | `#E85D2A` | Primary action buttons, Rust isolation active indicators |
| `accent-cyan` | `#38BDF8` | Telemetry graphs, Btrfs snapshot links, info badges |
| `status-ok` | `#22C55E` | Verified kernel/isolation/update healthy state |
| `status-warn` | `#F59E0B` | Pending updates, fallback scheduler warnings |
| `text-primary` | `#F1F5F9` | Primary labels |
| `text-muted` | `#94A3B8` | Secondary metadata & hints |

---

## 6. Pragmatic Full-Rust Userland Matrix

| Domain | Traditional GNU/C | AchrustOS Default | Compatibility Strategy |
| :--- | :--- | :--- | :--- |
| Privilege escalation | `sudo` | `sudo-rs` | Drop-in `/etc/sudoers` compatibility |
| AUR & Package UI | `yay` / `pamac` | `paru` + `achrust-updater` | Native Arch ALPM + Btrfs transactions |
| Time sync | `chrony` / `ntpd` | `ntpd-rs` | Memory-safe NTS/NTP daemon |
| Coreutils | GNU `coreutils` | Guarded `uutils-coreutils` | Installed in `/usr/lib/achrust/uutils` + interactive PATH preference; GNU preserved in `/usr/bin` for `makepkg`/Arch hooks until verified 100% |
| CLI & Shell UX | `ls`, `cat`, `grep`, `find`, `konsole` | `eza`, `bat`, `ripgrep`, `fd`, `zoxide`, `starship`, `alacritty` | Preconfigured in `/etc/skel` alongside KDE Konsole |
| OS Installer | `calamares` (C++/Qt) | `achrust-installer` (Rust + Slint) | Native Btrfs/LUKS2/Limine/HW awareness |
| HW Tuning | `tuned` (Python) / `gamemode` (C) | `achrust-hwd` + `scx-achrust` (Rust) | Sub-millisecond Rust daemon + systemd units |
