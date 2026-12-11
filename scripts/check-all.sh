#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT_DIR}"

echo "[1/4] Checking shell scripts, PKGBUILDs, and GPL-3.0 license..."
test -f LICENSE && grep -q "GNU GENERAL PUBLIC LICENSE" LICENSE
bash -n scripts/build-iso.sh scripts/test-qemu.sh scripts/smoke-test-qemu.sh scripts/check-all.sh
bash -n iso/profiledef.sh iso/airootfs/usr/local/bin/achrust-rust-userland-check iso/airootfs/usr/local/bin/achrust-live-init
test -L iso/airootfs/etc/systemd/system/display-manager.service
test -L iso/airootfs/etc/systemd/system/default.target
bash -n kernel/linux-achrust/PKGBUILD packaging/achrust-core-tools/PKGBUILD packaging/achrust-kde-theme/PKGBUILD packaging/achrust-mirrorlist/PKGBUILD packaging/achrust-keyring/PKGBUILD

echo "[2/4] Validating KDE Plasma 6 theme JSON, SVG, and SDDM QML assets..."
python3 - <<'PY'
import json, pathlib, xml.etree.ElementTree as ET
for p in [
    "iso/airootfs/usr/share/plasma/look-and-feel/org.achrustos.obsidian.desktop/metadata.json",
    "iso/airootfs/usr/share/wallpapers/AchrustObsidian/metadata.json",
]:
    data = json.loads(pathlib.Path(p).read_text())
    assert "KPlugin" in data, f"Missing KPlugin in {p}"
for svg in [
    "iso/airootfs/usr/share/wallpapers/AchrustObsidian/contents/images/3840x2160.svg",
    "iso/airootfs/usr/share/Kvantum/AchrustObsidian/AchrustObsidian.svg",
]:
    ET.parse(svg)
qml = pathlib.Path("iso/airootfs/usr/share/sddm/themes/achrust/Main.qml").read_text()
assert "sddm.login(" in qml and "import QtQuick" in qml
print("KDE Plasma 6 / Kvantum / SDDM assets verified.")
PY

echo "[3/4] Running Rust workspace unit & integration tests..."
cargo test --workspace --offline

echo "[4/4] Running safe dry-run CLI smoke tests..."
cargo run --offline -q -p achrust-hw -- status
cargo run --offline -q -p achrust-installer -- --headless --dry-run true --disk /dev/vda --hostname achrust --username dev >/dev/null
cargo run --offline -q -p achrust-updater -- --dry-run true upgrade >/dev/null
cargo run --offline -q -p achrust-control -- --headless
cargo run --offline -q -p achrust-welcome -- list >/dev/null
cargo run --offline -q -p achrust-welcome -- install gaming daily --dry-run true >/dev/null
cargo run --offline -q -p scx-achrust -- status
cargo run --offline -q -p achrust-ebpf-guard -- audit
cargo run --offline -q -p achrust-ebpf-guard -- compile-policy >/dev/null
cargo run --offline -q -p achrust-ebpf-guard -- attach --dry-run true >/dev/null
cargo run --offline -q -p achrust-ebpf-guard -- simulate --path /.snapshots/pre-1 --write true --uid 1000
cargo run --offline -q -p achrust-ublk -- probe
cargo run --offline -q -p achrust-ublk -- bench --size-mib 4 --ops 64 --verify-integrity true

echo "All AchrustOS checks passed!"
