#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Headless QEMU UEFI smoke test for AchrustOS ISO.
# Boots the ISO with OVMF + serial console and verifies kernel & init boot markers.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/out"
ISO_FILE="${1:-$(ls -t "${OUT_DIR}"/*.iso 2>/dev/null | head -n 1 || true)}"
TIMEOUT_SEC="${ACHRUST_SMOKE_TIMEOUT:-120}"
LOG_FILE="${ROOT_DIR}/work/qemu-smoke.log"

if [[ -z "${ISO_FILE}" || ! -f "${ISO_FILE}" ]]; then
  echo "ERROR: No ISO found in ${OUT_DIR}. Run ./scripts/build-iso.sh first or pass an ISO path." >&2
  exit 1
fi

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
  echo "ERROR: qemu-system-x86_64 is not installed." >&2
  exit 1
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

mkdir -p "$(dirname "${LOG_FILE}")"
: > "${LOG_FILE}"

echo "[smoke-test] Booting ${ISO_FILE} in headless QEMU (timeout=${TIMEOUT_SEC}s)..."
timeout "${TIMEOUT_SEC}" qemu-system-x86_64 \
  "${KVM_ARGS[@]}" \
  "${UEFI_ARGS[@]}" \
  -m 2048 \
  -smp 2 \
  -cdrom "${ISO_FILE}" \
  -nographic \
  -display none \
  -serial "file:${LOG_FILE}" \
  -monitor none \
  -no-reboot || true

if grep -Eqi "(Linux version|Welcome to|systemd\[1\]|archiso|achrust)" "${LOG_FILE}"; then
  echo "[smoke-test] PASS: Detected Linux kernel / live environment boot markers."
  grep -Ei "(Linux version|Welcome to|systemd\[1\]|archiso|achrust)" "${LOG_FILE}" | head -n 10
  exit 0
fi

echo "[smoke-test] WARN/FAIL: Expected boot markers not found within ${TIMEOUT_SEC}s." >&2
echo "--- Last 40 lines of serial output ---" >&2
tail -n 40 "${LOG_FILE}" >&2 || true
exit 1
