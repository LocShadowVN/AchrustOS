// SPDX-License-Identifier: GPL-3.0-only
//! Shared `#![no_std]` ABI between `achrust-ebpf-lsm` (Ring 0 eBPF verifier sandbox)
//! and `achrust-ebpf-guard` (Ring 3 Rust policy compiler & audit daemon).

#![cfg_attr(not(test), no_std)]

/// Maximum bytes stored per protected path prefix in BPF maps.
pub const MAX_PREFIX_LEN: usize = 64;

/// Maximum number of protected path prefixes supported in the fixed BPF Array map.
pub const MAX_PROTECTED_PREFIXES: usize = 32;

/// Maximum bytes sampled from a path for audit ring-buffer events.
pub const MAX_AUDIT_PATH_LEN: usize = 64;

/// Policy enforcement flags stored in `PolicyConfig.flags`.
pub const FLAG_ENFORCE_LSM: u32 = 1 << 0;
pub const FLAG_BLOCK_UNSIGNED_KMODS: u32 = 1 << 1;
pub const FLAG_RESTRICT_UNPRIV_BPF: u32 = 1 << 2;
pub const FLAG_AUDIT_ALL_ALLOWS: u32 = 1 << 3;

/// Per-prefix protection flags stored in `ProtectedPrefix.flags`.
pub const PREFIX_PROTECT_WRITE: u32 = 1 << 0;
pub const PREFIX_PROTECT_UNLINK: u32 = 1 << 1;
pub const PREFIX_ALLOW_ROOT_UPDATER: u32 = 1 << 2;

/// Global policy configuration shared in a single-element BPF Array map.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyConfig {
    pub abi_version: u32,
    pub flags: u32,
    pub prefix_count: u32,
    pub trusted_updater_pid: u32,
}

impl PolicyConfig {
    pub const ABI_VERSION: u32 = 1;

    pub const fn new(flags: u32, prefix_count: u32, trusted_updater_pid: u32) -> Self {
        Self {
            abi_version: Self::ABI_VERSION,
            flags,
            prefix_count,
            trusted_updater_pid,
        }
    }

    #[inline(always)]
    pub const fn is_enforcing(&self) -> bool {
        (self.flags & FLAG_ENFORCE_LSM) != 0
    }

    #[inline(always)]
    pub const fn blocks_kmods(&self) -> bool {
        (self.flags & FLAG_BLOCK_UNSIGNED_KMODS) != 0
    }
}

/// Fixed-size protected path prefix entry stored inside a BPF Array map.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectedPrefix {
    pub len: u32,
    pub flags: u32,
    pub hash: u64,
    pub bytes: [u8; MAX_PREFIX_LEN],
}

impl ProtectedPrefix {
    pub const fn empty() -> Self {
        Self {
            len: 0,
            flags: 0,
            hash: 0,
            bytes: [0u8; MAX_PREFIX_LEN],
        }
    }

    /// Compiles a UTF-8 path prefix (e.g. `/.snapshots`, `/boot/limine.conf`)
    /// into a bounded verifier-friendly entry. Returns `None` if empty or too long.
    pub fn from_path(path: &str, flags: u32) -> Option<Self> {
        let raw = path.as_bytes();
        if raw.is_empty() || raw.len() > MAX_PREFIX_LEN || raw[0] != b'/' {
            return None;
        }
        // Trim trailing slash unless root "/"
        let mut trimmed_len = raw.len();
        while trimmed_len > 1 && raw[trimmed_len - 1] == b'/' {
            trimmed_len -= 1;
        }
        let mut bytes = [0u8; MAX_PREFIX_LEN];
        let mut i = 0;
        while i < trimmed_len {
            bytes[i] = raw[i];
            i += 1;
        }
        Some(Self {
            len: trimmed_len as u32,
            flags,
            hash: fnv1a_64(&bytes[..trimmed_len]),
            bytes,
        })
    }
}

/// LSM hook identifier emitted inside [`LsmAuditEvent`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LsmHookKind {
    FileOpen = 1,
    InodeUnlink = 2,
    InodeRename = 3,
    BprmCheckSecurity = 4,
    KernelModuleRequest = 5,
}

/// Structured audit record pushed from Ring 0 eBPF LSM to Ring 3 via `RingBuf`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LsmAuditEvent {
    pub pid: u32,
    pub uid: u32,
    pub hook: u32,
    pub denied: u32,
    pub matched_hash: u64,
    pub comm: [u8; 16],
    pub path_sample: [u8; MAX_AUDIT_PATH_LEN],
}

impl LsmAuditEvent {
    pub const fn zeroed() -> Self {
        Self {
            pid: 0,
            uid: 0,
            hook: 0,
            denied: 0,
            matched_hash: 0,
            comm: [0u8; 16],
            path_sample: [0u8; MAX_AUDIT_PATH_LEN],
        }
    }
}

/// Deterministic 64-bit FNV-1a hash (bounded loop, no heap, BPF verifier safe).
#[inline(always)]
pub const fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < data.len() {
        hash ^= data[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

/// Checks whether `candidate` matches `prefix` exactly or as a proper directory descendant.
///
/// For example:
/// - prefix `/.snapshots` matches `/.snapshots` and `/.snapshots/pre-upgrade-1`
/// - prefix `/.snapshots` does NOT match `/.snapshots-backup`
#[inline(always)]
pub fn matches_protected_prefix(candidate: &[u8], prefix: &ProtectedPrefix) -> bool {
    let plen = prefix.len as usize;
    if plen == 0 || plen > MAX_PREFIX_LEN || candidate.len() < plen {
        return false;
    }

    let mut i = 0;
    while i < MAX_PREFIX_LEN {
        if i >= plen {
            break;
        }
        if candidate[i] != prefix.bytes[i] {
            return false;
        }
        i += 1;
    }

    // Exact match, root prefix "/", or directory boundary '/'
    if candidate.len() == plen {
        return true;
    }
    if plen == 1 && prefix.bytes[0] == b'/' {
        return true;
    }
    candidate[plen] == b'/'
}

/// Evaluates whether a path matches any active prefix in `table[..count]`.
#[inline(always)]
pub fn match_policy_table<'a>(
    candidate: &[u8],
    table: &'a [ProtectedPrefix],
    count: usize,
) -> Option<&'a ProtectedPrefix> {
    let limit = if count < table.len() {
        count
    } else {
        table.len()
    };
    let bounded = if limit < MAX_PROTECTED_PREFIXES {
        limit
    } else {
        MAX_PROTECTED_PREFIXES
    };
    let mut idx = 0;
    while idx < bounded {
        if matches_protected_prefix(candidate, &table[idx]) {
            return Some(&table[idx]);
        }
        idx += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn abi_struct_sizes_are_aligned_and_stable() {
        assert_eq!(size_of::<PolicyConfig>(), 16);
        assert_eq!(size_of::<ProtectedPrefix>(), 80);
        assert_eq!(size_of::<LsmAuditEvent>(), 104);
    }

    #[test]
    fn enforces_directory_boundary_on_protected_prefixes() {
        let p = ProtectedPrefix::from_path(
            "/.snapshots/",
            PREFIX_PROTECT_WRITE | PREFIX_PROTECT_UNLINK,
        )
        .unwrap();
        assert_eq!(p.len as usize, "/.snapshots".len());

        assert!(matches_protected_prefix(b"/.snapshots", &p));
        assert!(matches_protected_prefix(b"/.snapshots/pre-upgrade-123", &p));
        assert!(!matches_protected_prefix(b"/.snapshots-other/file", &p));
        assert!(!matches_protected_prefix(b"/home/user/.snapshots", &p));
    }

    #[test]
    fn matches_table_and_rejects_invalid_prefixes() {
        assert!(ProtectedPrefix::from_path("relative/path", 1).is_none());
        assert!(ProtectedPrefix::from_path("", 1).is_none());

        let t = [
            ProtectedPrefix::from_path("/boot/limine.conf", PREFIX_PROTECT_WRITE).unwrap(),
            ProtectedPrefix::from_path("/etc/sudoers", PREFIX_PROTECT_WRITE).unwrap(),
        ];
        assert!(match_policy_table(b"/boot/limine.conf", &t, 2).is_some());
        assert!(match_policy_table(b"/etc/sudoers", &t, 2).is_some());
        assert!(match_policy_table(b"/etc/sudoers.bak", &t, 2).is_none());
    }
}
