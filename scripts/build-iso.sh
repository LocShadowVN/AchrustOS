#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK_DIR="${ROOT_DIR}/work"
OUT_DIR="${ROOT_DIR}/out"
ISO_PROFILE="${ROOT_DIR}/iso"

mkdir -p "${OUT_DIR}"

stage_binaries() {
  echo "[1/3] Building AchrustOS Rust release binaries..."
  (cd "${ROOT_DIR}" && cargo build --workspace --release)
  mkdir -p "${ISO_PROFILE}/airootfs/usr/local/bin"
  for bin in achrust-installer achrust-updater achrust-hwd achrust-control scx-achrust achrust-ebpf-guard achrust-ublk; do
    cp -f "${ROOT_DIR}/target/release/${bin}" "${ISO_PROFILE}/airootfs/usr/local/bin/${bin}"
    chmod 755 "${ISO_PROFILE}/airootfs/usr/local/bin/${bin}"
  done
}

build_native_arch() {
  echo "[2/3] Running mkarchiso natively on Arch Linux..."
  sudo rm -rf "${WORK_DIR}"
  sudo mkarchiso -v -w "${WORK_DIR}" -o "${OUT_DIR}" "${ISO_PROFILE}"
}

build_via_container() {
  local runtime="$1"
  echo "[2/3] Host is not Arch Linux; building ISO inside privileged ${runtime} (archlinux:latest)..."
  "${runtime}" run --rm --privileged \
    -v "${ROOT_DIR}:/workspace" \
    archlinux:latest \
    bash -euo pipefail -c '
      pacman-key --init
      pacman -Sy --noconfirm archiso
      rm -rf /workspace/work
      mkarchiso -v -w /workspace/work -o /workspace/out /workspace/iso
    '
}

stage_binaries

if command -v mkarchiso >/dev/null 2>&1; then
  build_native_arch
elif command -v podman >/dev/null 2>&1; then
  build_via_container podman
elif command -v docker >/dev/null 2>&1; then
  build_via_container docker
else
  echo "Error: mkarchiso not found (non-Arch host) and neither podman nor docker is installed." >&2
  echo "Install podman/docker on Debian/Ubuntu, or run this script on an Arch Linux host/VM." >&2
  exit 1
fi

echo "[3/3] AchrustOS ISO ready in ${OUT_DIR}:"
ls -lh "${OUT_DIR}"/*.iso
