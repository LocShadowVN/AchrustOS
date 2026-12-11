#!/usr/bin/env bash
# shellcheck disable=SC2034

iso_name="achrustos"
iso_label="ACHRUST_$(date --date="@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y%m)"
iso_publisher="AchrustOS <https://github.com/LocShadowVN/AchrustOS>"
iso_application="AchrustOS Live/Install ISO (Arch + Hybrid Rust + Btrfs + KDE Plasma 6)"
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
airootfs_image_tool_options=('-comp' 'zstd' '-Xcompression-level' '15' '-b' '1M')
bootstrap_tarball_compression=('zstd' '-c' '-T0' '--auto-threads=logical' '--long' '-19')
file_permissions=(
  ["/etc/sudoers.d/10-achrust-live"]="0:0:440"
  ["/usr/local/bin/achrust-rust-userland-check"]="0:0:755"
  ["/usr/local/bin/achrust-live-init"]="0:0:755"
)
