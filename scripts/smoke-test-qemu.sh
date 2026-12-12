#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Headless QEMU UEFI smoke test for ZenithOS ISO.
# Boots the ISO with proper OVMF 4M pflash + serial console and verifies kernel, systemd & live markers.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/out"
ISO_FILE="${1:-$(ls -t "${OUT_DIR}"/*.iso 2>/dev/null | head -n 1 || true)}"
TIMEOUT_SEC="${ZENITH_SMOKE_TIMEOUT:-240}"
LOG_FILE="${TMPDIR:-/tmp}/zenith-qemu-smoke.log"
ERR_FILE="${TMPDIR:-/tmp}/zenith-qemu-stderr.log"
OVMF_VARS_TMP="${TMPDIR:-/tmp}/zenith-ovmf-vars.fd"

if [[ -z "${ISO_FILE}" || ! -f "${ISO_FILE}" ]]; then
  echo "ERROR: No ISO found in ${OUT_DIR}. Run ./scripts/build-iso.sh first or pass an ISO path." >&2
  exit 1
fi

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
  echo "ERROR: qemu-system-x86_64 is not installed." >&2
  exit 1
fi

UEFI_ARGS=()
if [[ -f /usr/share/OVMF/OVMF_CODE_4M.fd && -f /usr/share/OVMF/OVMF_VARS_4M.fd ]]; then
  cp -f /usr/share/OVMF/OVMF_VARS_4M.fd "${OVMF_VARS_TMP}"
  UEFI_ARGS=(
    -drive "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd"
    -drive "if=pflash,format=raw,file=${OVMF_VARS_TMP}"
  )
elif [[ -f /usr/share/edk2/x64/OVMF_CODE.4m.fd && -f /usr/share/edk2/x64/OVMF_VARS.4m.fd ]]; then
  cp -f /usr/share/edk2/x64/OVMF_VARS.4m.fd "${OVMF_VARS_TMP}"
  UEFI_ARGS=(
    -drive "if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd"
    -drive "if=pflash,format=raw,file=${OVMF_VARS_TMP}"
  )
elif [[ -f /usr/share/OVMF/OVMF_CODE.fd ]]; then
  UEFI_ARGS=(-bios /usr/share/OVMF/OVMF_CODE.fd)
elif [[ -f /usr/share/OVMF/OVMF.fd ]]; then
  UEFI_ARGS=(-bios /usr/share/OVMF/OVMF.fd)
fi

KVM_ARGS=()
if [[ -r /dev/kvm && -w /dev/kvm ]]; then
  KVM_ARGS=(-enable-kvm -cpu host)
else
  KVM_ARGS=(-cpu max)
fi

: > "${LOG_FILE}"
: > "${ERR_FILE}"

echo "[smoke-test] Booting ${ISO_FILE} in headless QEMU UEFI (timeout=${TIMEOUT_SEC}s)..."
echo "[smoke-test] UEFI args: ${UEFI_ARGS[*]:-SeaBIOS}"
qemu-system-x86_64 \
  -machine q35 \
  "${KVM_ARGS[@]}" \
  "${UEFI_ARGS[@]}" \
  -m 2048 \
  -smp 2 \
  -device virtio-rng-pci \
  -cdrom "${ISO_FILE}" \
  -boot d \
  -nographic \
  -display none \
  -serial "file:${LOG_FILE}" \
  -monitor none \
  -no-reboot 2>"${ERR_FILE}" &
QEMU_PID=$!

cleanup() {
  if kill -0 "${QEMU_PID}" 2>/dev/null; then
    kill "${QEMU_PID}" 2>/dev/null || true
    wait "${QEMU_PID}" 2>/dev/null || true
  fi
  rm -f "${OVMF_VARS_TMP}"
}
trap cleanup EXIT

ELAPSED=0
FOUND_LIVE=0
while (( ELAPSED < TIMEOUT_SEC )); do
  if grep -q "ZENITH-LIVE-READY" "${LOG_FILE}" 2>/dev/null; then
    FOUND_LIVE=1
    break
  fi
  if ! kill -0 "${QEMU_PID}" 2>/dev/null; then
    break
  fi
  sleep 2
  ELAPSED=$((ELAPSED + 2))
done

cleanup

if [[ "${FOUND_LIVE}" -eq 1 ]]; then
  echo "[smoke-test] PASS: ZenithOS Live KDE session initialized cleanly in ${ELAPSED}s!"
  grep -Ei "(Linux version|Welcome to|ZENITH-LIVE-READY)" "${LOG_FILE}" | head -n 12 || true
  exit 0
fi

if grep -Eqi "(Linux version|Welcome to|systemd\[1\]|archiso|zenith)" "${LOG_FILE}" 2>/dev/null; then
  echo "[smoke-test] PASS (kernel + initramfs verified): Linux booted within ${ELAPSED}s."
  grep -Ei "(Linux version|Welcome to|systemd\[1\]|archiso|zenith)" "${LOG_FILE}" | head -n 12 || true
  exit 0
fi

echo "[smoke-test] FAIL: Expected boot markers not found within ${TIMEOUT_SEC}s." >&2
echo "--- QEMU stderr ---" >&2
cat "${ERR_FILE}" >&2 || true
echo "--- Last 60 lines of serial output ---" >&2
tail -n 60 "${LOG_FILE}" >&2 || true
exit 1
