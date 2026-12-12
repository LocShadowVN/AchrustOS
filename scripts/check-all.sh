#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT_DIR}"

echo "[1/4] Checking shell scripts, PKGBUILDs, and GPL-3.0 license..."
test -f LICENSE && grep -q "GNU GENERAL PUBLIC LICENSE" LICENSE
bash -n scripts/build-iso.sh scripts/test-qemu.sh scripts/smoke-test-qemu.sh scripts/check-all.sh
bash -n iso/profiledef.sh iso/airootfs/usr/local/bin/zenith-rust-userland-check iso/airootfs/usr/local/bin/zenith-live-init
test -L iso/airootfs/etc/systemd/system/display-manager.service
test -L iso/airootfs/etc/systemd/system/default.target
bash -n kernel/linux-zenith/PKGBUILD packaging/zenith-core-tools/PKGBUILD packaging/zenith-kde-theme/PKGBUILD packaging/zenith-mirrorlist/PKGBUILD packaging/zenith-keyring/PKGBUILD

echo "[2/4] Validating KDE Plasma 6 theme JSON, SVG, and SDDM QML assets..."
python3 - <<'PY'
import json, pathlib, xml.etree.ElementTree as ET
for p in [
    "iso/airootfs/usr/share/plasma/look-and-feel/org.zenithos.obsidian.desktop/metadata.json",
    "iso/airootfs/usr/share/wallpapers/ZenithObsidian/metadata.json",
]:
    data = json.loads(pathlib.Path(p).read_text())
    assert "KPlugin" in data, f"Missing KPlugin in {p}"
for svg in [
    "assets/logo/zenithos-icon.svg",
    "assets/logo/zenithos-wordmark.svg",
    "iso/airootfs/usr/share/pixmaps/zenithos-logo.svg",
    "iso/airootfs/usr/share/wallpapers/ZenithObsidian/contents/images/3840x2160.svg",
    "iso/airootfs/usr/share/Kvantum/ZenithObsidian/ZenithObsidian.svg",
]:
    ET.parse(svg)
qml = pathlib.Path("iso/airootfs/usr/share/sddm/themes/zenith/Main.qml").read_text()
assert "sddm.login(" in qml and "import QtQuick" in qml
print("KDE Plasma 6 / Kvantum / SDDM assets verified.")
PY

echo "[3/4] Running Rust workspace unit & integration tests..."
cargo test --workspace --offline

echo "[4/4] Running safe dry-run CLI smoke tests..."
cargo run --offline -q -p zenith-hw -- status
cargo run --offline -q -p zenith-installer -- --headless --dry-run true --disk /dev/vda --hostname zenith --username dev >/dev/null
cargo run --offline -q -p zenith-updater -- --dry-run true upgrade >/dev/null
cargo run --offline -q -p zenith-control -- --headless
cargo run --offline -q -p zenith-welcome -- list >/dev/null
cargo run --offline -q -p zenith-welcome -- install gaming daily --dry-run true >/dev/null
cargo run --offline -q -p scx-zenith -- status
cargo run --offline -q -p zenith-ebpf-guard -- audit
cargo run --offline -q -p zenith-ebpf-guard -- compile-policy >/dev/null
cargo run --offline -q -p zenith-ebpf-guard -- attach --dry-run true >/dev/null
cargo run --offline -q -p zenith-ebpf-guard -- simulate --path /.snapshots/pre-1 --write true --uid 1000
cargo run --offline -q -p zenith-ublk -- probe
cargo run --offline -q -p zenith-ublk -- bench --size-mib 4 --ops 64 --verify-integrity true

echo "All ZenithOS checks passed!"
