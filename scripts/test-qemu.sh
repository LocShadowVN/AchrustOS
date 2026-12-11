#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/out"
ISO_FILE="${1:-$(ls -t "${OUT_DIR}"/*.iso 2>/dev/null | head -n 1 || true)}"
DISK_IMG="${ROOT_DIR}/work/achrust-test-nvme.qcow2"

if [[ -z "${ISO_FILE}" || ! -f "${ISO_FILE}" ]]; then
  echo "No ISO found in ${OUT_DIR}. Run ./scripts/build-iso.sh first or pass an ISO path." >&2
  exit 1
fi

mkdir -p "$(dirname "${DISK_IMG}")"
if [[ ! -f "${DISK_IMG}" ]]; then
  qemu-img create -f qcow2 "${DISK_IMG}" 24G
fi

OVMF_CODE=""
for cand in \
  /usr/share/OVMF/OVMF_CODE_4M.fd \
  /usr/share/OVMF/OVMF_CODE.fd \
  /usr/share/edk2/x64/OVMF_CODE.4m.fd \
  /usr/share/edk2/x64/OVMF_CODE.fd; do
  if [[ -f "${cand}" ]]; then
    OVMF_CODE="${cand}"
    break
  fi
done

KVM_ARGS=()
if [[ -r /dev/kvm && -w /dev/kvm ]]; then
  KVM_ARGS=(-enable-kvm -cpu host)
else
  KVM_ARGS=(-cpu max)
fi

UEFI_ARGS=()
if [[ -n "${OVMF_CODE}" ]]; then
  UEFI_ARGS=(-bios "${OVMF_CODE}")
fi

echo "Booting AchrustOS ISO in QEMU: ${ISO_FILE}"
exec qemu-system-x86_64 \
  "${KVM_ARGS[@]}" \
  "${UEFI_ARGS[@]}" \
  -m 4096 \
  -smp 4 \
  -cdrom "${ISO_FILE}" \
  -drive "file=${DISK_IMG},if=none,id=nvme0,format=qcow2" \
  -device nvme,serial=achrust01,drive=nvme0 \
  -device virtio-vga-gl \
  -display gtk,gl=on \
  -netdev user,id=net0 \
  -device virtio-net-pci,netdev=net0
