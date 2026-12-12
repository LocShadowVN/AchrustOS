#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/out"
ISO_FILE="${1:-$(ls -t "${OUT_DIR}"/*.iso 2>/dev/null | head -n 1 || true)}"
DISK_IMG="${ROOT_DIR}/work/zenith-test-nvme.qcow2"
OVMF_VARS_LOCAL="${ROOT_DIR}/work/zenith-ovmf-vars.fd"

if [[ -z "${ISO_FILE}" || ! -f "${ISO_FILE}" ]]; then
  echo "No ISO found in ${OUT_DIR}. Run ./scripts/build-iso.sh first or pass an ISO path." >&2
  exit 1
fi

mkdir -p "$(dirname "${DISK_IMG}")"
if [[ ! -f "${DISK_IMG}" ]]; then
  qemu-img create -f qcow2 "${DISK_IMG}" 24G
fi

UEFI_ARGS=()
if [[ -f /usr/share/OVMF/OVMF_CODE_4M.fd && -f /usr/share/OVMF/OVMF_VARS_4M.fd ]]; then
  [[ -f "${OVMF_VARS_LOCAL}" ]] || cp /usr/share/OVMF/OVMF_VARS_4M.fd "${OVMF_VARS_LOCAL}"
  UEFI_ARGS=(
    -drive "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd"
    -drive "if=pflash,format=raw,file=${OVMF_VARS_LOCAL}"
  )
elif [[ -f /usr/share/edk2/x64/OVMF_CODE.4m.fd && -f /usr/share/edk2/x64/OVMF_VARS.4m.fd ]]; then
  [[ -f "${OVMF_VARS_LOCAL}" ]] || cp /usr/share/edk2/x64/OVMF_VARS.4m.fd "${OVMF_VARS_LOCAL}"
  UEFI_ARGS=(
    -drive "if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd"
    -drive "if=pflash,format=raw,file=${OVMF_VARS_LOCAL}"
  )
elif [[ -f /usr/share/OVMF/OVMF_CODE.fd ]]; then
  UEFI_ARGS=(-bios /usr/share/OVMF/OVMF_CODE.fd)
fi

KVM_ARGS=()
if [[ -r /dev/kvm && -w /dev/kvm ]]; then
  KVM_ARGS=(-enable-kvm -cpu host)
else
  KVM_ARGS=(-cpu max)
fi

echo "Booting ZenithOS ISO in QEMU UEFI: ${ISO_FILE}"
exec qemu-system-x86_64 \
  -machine q35 \
  "${KVM_ARGS[@]}" \
  "${UEFI_ARGS[@]}" \
  -m 4096 \
  -smp 4 \
  -device virtio-rng-pci \
  -cdrom "${ISO_FILE}" \
  -drive "file=${DISK_IMG},if=none,id=nvme0,format=qcow2" \
  -device nvme,serial=zenith01,drive=nvme0 \
  -device virtio-vga-gl \
  -display gtk,gl=on \
  -netdev user,id=net0 \
  -device virtio-net-pci,netdev=net0
