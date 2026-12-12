#!/usr/bin/env bash
# shellcheck disable=SC2034

iso_name="zenithos"
iso_label="ZENITH_$(date --date="@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y%m)"
iso_publisher="ZenithOS <https://github.com/LocShadowVN/ZenithOS>"
iso_application="ZenithOS Live/Install ISO (Arch + Hybrid Rust + Btrfs + KDE Plasma 6)"
iso_version="$(date --date="@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y.%m.%d)"
install_dir="arch"
buildmodes=('iso')
bootmodes=(
  'bios.syslinux'
  'uefi.systemd-boot'
)
arch="x86_64"
pacman_conf="pacman.conf"
airootfs_image_type="squashfs"
airootfs_image_tool_options=('-comp' 'zstd' '-Xcompression-level' '9' '-b' '1M')
bootstrap_tarball_compression=('zstd' '-c' '-T0' '--auto-threads=logical' '--long' '-19')
file_permissions=(
  ["/etc/sudoers.d/10-zenith-live"]="0:0:440"
  ["/usr/local/bin/zenith-rust-userland-check"]="0:0:755"
  ["/usr/local/bin/zenith-live-init"]="0:0:755"
)
