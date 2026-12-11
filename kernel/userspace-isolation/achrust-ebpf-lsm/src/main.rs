// SPDX-License-Identifier: GPL-3.0-only
//! `achrust-ebpf-lsm` — Pure-Rust Linux eBPF LSM security sandbox for AchrustOS.
//!
//! Runs inside the kernel eBPF verifier sandbox (Ring 0 without unsafe C kernel
//! patching) to protect critical immutable OS surfaces from tampering:
//! - `/.snapshots` (Btrfs transactional rollback integrity)
//! - `/boot/limine.conf` (bootloader integrity)
//! - `/etc/sudoers` (privilege escalation guard)
//! - Unapproved dynamic kernel module autoloading (`kernel_module_request`)
//!
//! Build target: `bpfel-unknown-none` using `cargo +nightly` + `bpf-linker`.

#![no_std]
#![no_main]

use achrust_ebpf_common::{
    match_policy_table, LsmAuditEvent, LsmHookKind, PolicyConfig, ProtectedPrefix,
    MAX_AUDIT_PATH_LEN, MAX_PROTECTED_PREFIXES, PREFIX_ALLOW_ROOT_UPDATER, PREFIX_PROTECT_UNLINK,
    PREFIX_PROTECT_WRITE,
};
use aya_ebpf::{
    helpers::{
        bpf_get_current_comm, bpf_get_current_pid_tgid, bpf_get_current_uid_gid,
        bpf_probe_read_kernel_str_bytes,
    },
    macros::{lsm, map},
    maps::{Array, PerCpuArray, RingBuf},
    programs::LsmContext,
};

const EPERM: i32 = -1;
const O_WRONLY: u32 = 0o1;
const O_RDWR: u32 = 0o2;
const O_CREAT: u32 = 0o100;
const O_TRUNC: u32 = 0o1000;
const WRITE_OPEN_MASK: u32 = O_WRONLY | O_RDWR | O_CREAT | O_TRUNC;

/// Per-CPU scratch buffer avoiding the 512-byte eBPF stack frame limit.
#[repr(C)]
struct PathScratch {
    buf: [u8; MAX_AUDIT_PATH_LEN],
}

/// Global policy flags pushed from `achrust-ebpf-guard`.
#[map(name = "POLICY_CONFIG")]
static POLICY_CONFIG: Array<PolicyConfig> = Array::with_max_entries(1, 0);

/// Protected path prefix table (`/.snapshots`, `/boot/limine.conf`, `/etc/sudoers`, ...).
#[map(name = "PROTECTED_PREFIXES")]
static PROTECTED_PREFIXES: Array<ProtectedPrefix> =
    Array::with_max_entries(MAX_PROTECTED_PREFIXES as u32, 0);

/// Per-CPU scratch space for path inspection.
#[map(name = "PATH_SCRATCH")]
static PATH_SCRATCH: PerCpuArray<PathScratch> = PerCpuArray::with_max_entries(1, 0);

/// Structured security audit events streamed to `achrust-ebpf-guard` in Ring 3.
#[map(name = "AUDIT_EVENTS")]
static AUDIT_EVENTS: RingBuf = RingBuf::with_byte_size(256 * 1024, 0);

/// Protects immutable paths from unauthorized write/truncate opens.
#[lsm(hook = "file_open")]
pub fn achrust_file_open(ctx: LsmContext) -> i32 {
    match try_file_open(ctx) {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

fn try_file_open(ctx: LsmContext) -> Result<i32, i64> {
    let cfg = match POLICY_CONFIG.get(0) {
        Some(c) => *c,
        None => return Ok(0),
    };

    // Inspect open flags passed in arg1 when available, otherwise treat conservatively
    let open_flags: u32 = unsafe { ctx.arg::<u32>(1) };
    if (open_flags & WRITE_OPEN_MASK) == 0 {
        return Ok(0);
    }

    let path_ptr: *const u8 = unsafe { ctx.arg::<*const u8>(0) };
    evaluate_path_access(
        &cfg,
        path_ptr,
        LsmHookKind::FileOpen,
        PREFIX_PROTECT_WRITE,
    )
}

/// Blocks destructive deletion of protected snapshots, bootloader config, or sudoers.
#[lsm(hook = "inode_unlink")]
pub fn achrust_inode_unlink(ctx: LsmContext) -> i32 {
    match try_inode_unlink(ctx) {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

fn try_inode_unlink(ctx: LsmContext) -> Result<i32, i64> {
    let cfg = match POLICY_CONFIG.get(0) {
        Some(c) => *c,
        None => return Ok(0),
    };

    let dentry_name_ptr: *const u8 = unsafe { ctx.arg::<*const u8>(1) };
    evaluate_path_access(
        &cfg,
        dentry_name_ptr,
        LsmHookKind::InodeUnlink,
        PREFIX_PROTECT_UNLINK,
    )
}

/// Restricts dynamic Ring 0 kernel module autoloading when `FLAG_BLOCK_UNSIGNED_KMODS` is set.
#[lsm(hook = "kernel_module_request")]
pub fn achrust_kernel_module_request(ctx: LsmContext) -> i32 {
    match try_kernel_module_request(ctx) {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

fn try_kernel_module_request(ctx: LsmContext) -> Result<i32, i64> {
    let cfg = match POLICY_CONFIG.get(0) {
        Some(c) => *c,
        None => return Ok(0),
    };
    if !cfg.blocks_kmods() {
        return Ok(0);
    }

    let uid = bpf_get_current_uid_gid() as u32;
    let pid = (bpf_get_current_pid_tgid() >> 32) as u32;
    let kmod_name_ptr: *const u8 = unsafe { ctx.arg::<*const u8>(0) };

    let mut sample = [0u8; MAX_AUDIT_PATH_LEN];
    let _ = unsafe { bpf_probe_read_kernel_str_bytes(kmod_name_ptr, &mut sample) };

    // Always allow trusted updater / root boot-time module setup unless strict non-root request
    let denied = uid != 0 || (cfg.trusted_updater_pid != 0 && pid != cfg.trusted_updater_pid);
    emit_audit_event(
        pid,
        uid,
        LsmHookKind::KernelModuleRequest,
        denied && cfg.is_enforcing(),
        0,
        &sample,
    );

    if denied && cfg.is_enforcing() {
        Ok(EPERM)
    } else {
        Ok(0)
    }
}

/// Audits binary execution (`bprm_check_security`) for Ring 3 anomaly telemetry.
#[lsm(hook = "bprm_check_security")]
pub fn achrust_bprm_check(ctx: LsmContext) -> i32 {
    match try_bprm_check(ctx) {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

fn try_bprm_check(ctx: LsmContext) -> Result<i32, i64> {
    let cfg = match POLICY_CONFIG.get(0) {
        Some(c) => *c,
        None => return Ok(0),
    };

    let filename_ptr: *const u8 = unsafe { ctx.arg::<*const u8>(0) };
    let Some(scratch) = PATH_SCRATCH.get_ptr_mut(0) else {
        return Ok(0);
    };
    let buf = unsafe { &mut (*scratch).buf };
    *buf = [0u8; MAX_AUDIT_PATH_LEN];

    let read_slice = match unsafe { bpf_probe_read_kernel_str_bytes(filename_ptr, buf) } {
        Ok(s) => s,
        Err(_) => return Ok(0),
    };

    // Audit executions originating from `/tmp/` or `/dev/shm/`
    let suspicious = (read_slice.len() >= 5 && &read_slice[..5] == b"/tmp/")
        || (read_slice.len() >= 9 && &read_slice[..9] == b"/dev/shm/");

    if suspicious {
        let pid = (bpf_get_current_pid_tgid() >> 32) as u32;
        let uid = bpf_get_current_uid_gid() as u32;
        emit_audit_event(
            pid,
            uid,
            LsmHookKind::BprmCheckSecurity,
            false,
            achrust_ebpf_common::fnv1a_64(read_slice),
            buf,
        );
        if cfg.is_enforcing() && uid != 0 {
            return Ok(EPERM);
        }
    }
    Ok(0)
}

fn evaluate_path_access(
    cfg: &PolicyConfig,
    path_ptr: *const u8,
    hook: LsmHookKind,
    required_prefix_flag: u32,
) -> Result<i32, i64> {
    let Some(scratch) = PATH_SCRATCH.get_ptr_mut(0) else {
        return Ok(0);
    };
    let buf = unsafe { &mut (*scratch).buf };
    *buf = [0u8; MAX_AUDIT_PATH_LEN];

    let path_bytes = match unsafe { bpf_probe_read_kernel_str_bytes(path_ptr, buf) } {
        Ok(s) => s,
        Err(_) => return Ok(0),
    };

    let count = (cfg.prefix_count as usize).min(MAX_PROTECTED_PREFIXES);
    let mut matched: Option<ProtectedPrefix> = None;

    // Bounded verifier-safe scan over PROTECTED_PREFIXES
    for idx in 0..MAX_PROTECTED_PREFIXES {
        if idx >= count {
            break;
        }
        if let Some(entry) = PROTECTED_PREFIXES.get(idx as u32) {
            if (entry.flags & required_prefix_flag) != 0
                && match_policy_table(path_bytes, core::slice::from_ref(entry), 1).is_some()
            {
                matched = Some(*entry);
                break;
            }
        }
    }

    let Some(rule) = matched else {
        return Ok(0);
    };

    let pid = (bpf_get_current_pid_tgid() >> 32) as u32;
    let uid = bpf_get_current_uid_gid() as u32;

    // Allow the authenticated AchrustOS transactional updater PID when explicitly authorized
    if (rule.flags & PREFIX_ALLOW_ROOT_UPDATER) != 0
        && uid == 0
        && cfg.trusted_updater_pid != 0
        && pid == cfg.trusted_updater_pid
    {
        return Ok(0);
    }

    let deny = cfg.is_enforcing();
    emit_audit_event(pid, uid, hook, deny, rule.hash, buf);

    if deny {
        Ok(EPERM)
    } else {
        Ok(0)
    }
}

fn emit_audit_event(
    pid: u32,
    uid: u32,
    hook: LsmHookKind,
    denied: bool,
    matched_hash: u64,
    path_sample: &[u8; MAX_AUDIT_PATH_LEN],
) {
    if let Some(mut entry) = AUDIT_EVENTS.reserve::<LsmAuditEvent>(0) {
        let mut ev = LsmAuditEvent::zeroed();
        ev.pid = pid;
        ev.uid = uid;
        ev.hook = hook as u32;
        ev.denied = u32::from(denied);
        ev.matched_hash = matched_hash;
        if let Ok(comm) = bpf_get_current_comm() {
            ev.comm = comm;
        }
        ev.path_sample = *path_sample;
        entry.write(ev);
        entry.submit(0);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    unsafe { core::hint::unreachable_unchecked() }
}
