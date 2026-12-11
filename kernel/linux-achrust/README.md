# `linux-achrust` Kernel Build Guide

This package builds an Arch Linux kernel configured for **AchrustOS Hybrid Rust Isolation**:

- **Ring 0 Rust (`CONFIG_RUST=y`)**: Built with `LLVM=1`, `bindgen`, and `rust-src` so in-tree and out-of-tree Rust modules (`achrust_guard.ko`) compile with compile-time memory safety.
- **Ring 3 Offloading**: Enables `CONFIG_SCHED_CLASS_EXT=y` (`sched_ext`), `CONFIG_BLK_DEV_UBLK=y` (`ublk` io_uring block drivers), `CONFIG_FUSE_PASSTHROUGH=y`, and `CONFIG_BPF_LSM=y` + BTF for pure-Rust `Aya` eBPF hooks.
- **Performance & Storage**: Native Btrfs + ZRAM Zstd + 1000Hz preemption + ThinLTO + `-march=x86-64-v3` (override via `ACHRUST_MARCH=native`).

## Build on Arch Linux (or inside the AchrustOS build container)

```bash
cd kernel/linux-achrust
makepkg -si
```

## Verify After Boot

```bash
# Confirm Rust-for-Linux & isolation features
achrust-hwd status

# Build and load the out-of-tree Rust kernel module
cd ../rust-modules/achrust_guard
make LLVM=1
sudo insmod achrust_guard.ko
dmesg | grep achrust_guard
```
