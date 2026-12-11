// SPDX-License-Identifier: GPL-3.0-only
//! `achrust-ebpf-guard`: Pure-Rust eBPF LSM policy compiler, verifier & isolation controller.
//!
//! Pairs directly with `achrust-ebpf-lsm` (compiled for `bpfel-unknown-none`) via
//! the shared `#![no_std]` ABI in `achrust-ebpf-common`.

use std::fs;
use std::path::{Path, PathBuf};

use achrust_ebpf_common::{
    FLAG_BLOCK_UNSIGNED_KMODS, FLAG_ENFORCE_LSM, FLAG_RESTRICT_UNPRIV_BPF, MAX_PROTECTED_PREFIXES,
    PREFIX_ALLOW_ROOT_UPDATER, PREFIX_PROTECT_UNLINK, PREFIX_PROTECT_WRITE, PolicyConfig,
    ProtectedPrefix, match_policy_table,
};
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EM_BPF: u16 = 247;

#[derive(Debug, Parser)]
#[command(
    name = "achrust-ebpf-guard",
    about = "AchrustOS eBPF LSM Policy Compiler, ELF Verifier & Isolation Controller"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Inspect kernel BTF, BPF LSM, BPF FS, ublk, and /dev/achrust_guard readiness.
    Audit,
    /// Print default AchrustOS eBPF isolation policy manifest (TOML).
    DefaultPolicy,
    /// Compile a TOML policy into the Ring 0 BPF map ABI payload (JSON summary).
    CompilePolicy {
        /// Optional path to policy TOML (uses built-in AchrustOS default if omitted).
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Optional trusted PID for `achrust-updater` transactional writes.
        #[arg(long, default_value_t = 0)]
        updater_pid: u32,
    },
    /// Simulate an LSM decision for a given path using the exact shared eBPF matcher.
    Simulate {
        #[arg(long)]
        path: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        write: bool,
        #[arg(long, default_value_t = false)]
        unlink: bool,
        #[arg(long, default_value_t = 1000)]
        uid: u32,
        #[arg(long, default_value_t = 4242)]
        pid: u32,
        #[arg(long, default_value_t = 0)]
        updater_pid: u32,
    },
    /// Validate a compiled `bpfel-unknown-none` ELF object for Aya LSM sections.
    VerifyElf { path: PathBuf },
    /// Load, pin, and attach the compiled Aya eBPF LSM ELF into `/sys/fs/bpf/achrust` and push policy maps.
    Attach {
        #[arg(long, default_value = "/usr/lib/achrust/ebpf/achrust-ebpf-lsm")]
        elf: PathBuf,
        #[arg(long)]
        policy: Option<PathBuf>,
        #[arg(long, default_value = "/sys/fs/bpf/achrust")]
        pin_dir: PathBuf,
        #[arg(long, default_value_t = 0)]
        updater_pid: u32,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
    /// Detach and unpin active AchrustOS eBPF LSM programs & maps.
    Detach {
        #[arg(long, default_value = "/sys/fs/bpf/achrust")]
        pin_dir: PathBuf,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IsolationPolicy {
    pub enforce_bpf_lsm: bool,
    pub block_unsigned_kmods: bool,
    pub restrict_unprivileged_bpf: bool,
    pub enable_ublk_userspace_block: bool,
    pub protected_paths: Vec<String>,
}

impl Default for IsolationPolicy {
    fn default() -> Self {
        Self {
            enforce_bpf_lsm: true,
            block_unsigned_kmods: false,
            restrict_unprivileged_bpf: true,
            enable_ublk_userspace_block: true,
            protected_paths: vec![
                "/boot/limine.conf".into(),
                "/.snapshots".into(),
                "/etc/sudoers".into(),
                "/etc/sudoers.d".into(),
                "/usr/lib/achrust".into(),
            ],
        }
    }
}

/// Compiled BPF map representation ready to load into `POLICY_CONFIG` and `PROTECTED_PREFIXES`.
#[derive(Debug, Clone)]
pub struct CompiledPolicy {
    pub config: PolicyConfig,
    pub prefixes: Vec<ProtectedPrefix>,
}

#[derive(Debug, Serialize)]
struct CompiledPolicyReport {
    abi_version: u32,
    flags: u32,
    enforcing: bool,
    blocks_kmods: bool,
    trusted_updater_pid: u32,
    protected_prefixes: Vec<CompiledPrefixEntry>,
}

#[derive(Debug, Serialize)]
struct CompiledPrefixEntry {
    path: String,
    len: u32,
    flags: u32,
    fnv1a_hash: String,
}

/// Result of inspecting a compiled eBPF ELF object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BpfElfInspection {
    pub machine_bpf: bool,
    pub little_endian_64: bool,
    pub section_count: u16,
    pub lsm_sections: Vec<String>,
    pub has_maps_section: bool,
}

/// Simulated LSM hook verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationVerdict {
    pub allowed: bool,
    pub reason: String,
    pub matched_hash: Option<u64>,
}

pub fn compile_policy(
    policy: &IsolationPolicy,
    trusted_updater_pid: u32,
) -> Result<CompiledPolicy> {
    if policy.protected_paths.len() > MAX_PROTECTED_PREFIXES {
        bail!(
            "policy declares {} protected paths, exceeding BPF map capacity ({MAX_PROTECTED_PREFIXES})",
            policy.protected_paths.len()
        );
    }

    let mut flags = 0u32;
    if policy.enforce_bpf_lsm {
        flags |= FLAG_ENFORCE_LSM;
    }
    if policy.block_unsigned_kmods {
        flags |= FLAG_BLOCK_UNSIGNED_KMODS;
    }
    if policy.restrict_unprivileged_bpf {
        flags |= FLAG_RESTRICT_UNPRIV_BPF;
    }

    let entry_flags = PREFIX_PROTECT_WRITE | PREFIX_PROTECT_UNLINK | PREFIX_ALLOW_ROOT_UPDATER;
    let mut prefixes = Vec::with_capacity(policy.protected_paths.len());
    for raw_path in &policy.protected_paths {
        let compiled = ProtectedPrefix::from_path(raw_path, entry_flags).with_context(|| {
            format!("invalid protected path `{raw_path}` (must start with `/` and be <= 64 bytes)")
        })?;
        prefixes.push(compiled);
    }

    let config = PolicyConfig::new(flags, prefixes.len() as u32, trusted_updater_pid);
    Ok(CompiledPolicy { config, prefixes })
}

pub fn simulate_access(
    compiled: &CompiledPolicy,
    path: &str,
    is_write: bool,
    is_unlink: bool,
    uid: u32,
    pid: u32,
) -> SimulationVerdict {
    if !is_write && !is_unlink {
        return SimulationVerdict {
            allowed: true,
            reason: "read-only access allowed".into(),
            matched_hash: None,
        };
    }

    let required_flag = if is_unlink {
        PREFIX_PROTECT_UNLINK
    } else {
        PREFIX_PROTECT_WRITE
    };

    if let Some(rule) = match_policy_table(
        path.as_bytes(),
        &compiled.prefixes,
        compiled.config.prefix_count as usize,
    ) {
        if (rule.flags & required_flag) == 0 {
            return SimulationVerdict {
                allowed: true,
                reason: "matched prefix without matching hook flag".into(),
                matched_hash: Some(rule.hash),
            };
        }
        if (rule.flags & PREFIX_ALLOW_ROOT_UPDATER) != 0
            && uid == 0
            && compiled.config.trusted_updater_pid != 0
            && pid == compiled.config.trusted_updater_pid
        {
            return SimulationVerdict {
                allowed: true,
                reason: format!("allowed trusted root updater pid={pid}"),
                matched_hash: Some(rule.hash),
            };
        }
        if compiled.config.is_enforcing() {
            return SimulationVerdict {
                allowed: false,
                reason: format!(
                    "DENIED (-EPERM): path `{path}` protected by BPF LSM (uid={uid}, pid={pid})"
                ),
                matched_hash: Some(rule.hash),
            };
        }
        return SimulationVerdict {
            allowed: true,
            reason: format!("AUDIT ONLY: path `{path}` matched protected prefix (enforcing=false)"),
            matched_hash: Some(rule.hash),
        };
    }

    SimulationVerdict {
        allowed: true,
        reason: "no protected prefix matched".into(),
        matched_hash: None,
    }
}

/// Serializes `PolicyConfig` into its exact 16-byte little-endian kernel ABI bytes.
pub fn encode_policy_config_bytes(cfg: &PolicyConfig) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&cfg.abi_version.to_le_bytes());
    out[4..8].copy_from_slice(&cfg.flags.to_le_bytes());
    out[8..12].copy_from_slice(&cfg.prefix_count.to_le_bytes());
    out[12..16].copy_from_slice(&cfg.trusted_updater_pid.to_le_bytes());
    out
}

/// Serializes `ProtectedPrefix` into its exact 80-byte little-endian kernel ABI bytes.
pub fn encode_protected_prefix_bytes(prefix: &ProtectedPrefix) -> [u8; 80] {
    let mut out = [0u8; 80];
    out[0..4].copy_from_slice(&prefix.len.to_le_bytes());
    out[4..8].copy_from_slice(&prefix.flags.to_le_bytes());
    out[8..16].copy_from_slice(&prefix.hash.to_le_bytes());
    out[16..80].copy_from_slice(&prefix.bytes);
    out
}

/// Builds the ordered `bpftool` invocation sequence to load, autoattach, and populate BPF maps.
pub fn plan_bpftool_attach_commands(
    elf: &Path,
    pin_dir: &Path,
    compiled: &CompiledPolicy,
) -> Vec<Vec<String>> {
    let pin = pin_dir.display().to_string();
    let mut cmds = Vec::new();
    cmds.push(vec![
        "prog".into(),
        "loadall".into(),
        elf.display().to_string(),
        pin.clone(),
        "autoattach".into(),
    ]);

    let cfg_bytes = encode_policy_config_bytes(&compiled.config);
    let mut cfg_cmd = vec![
        "map".into(),
        "update".into(),
        "pinned".into(),
        format!("{pin}/POLICY_CONFIG"),
        "key".into(),
        "hex".into(),
        "00".into(),
        "00".into(),
        "00".into(),
        "00".into(),
        "value".into(),
        "hex".into(),
    ];
    cfg_cmd.extend(cfg_bytes.iter().map(|b| format!("{b:02x}")));
    cmds.push(cfg_cmd);

    for (idx, prefix) in compiled.prefixes.iter().enumerate() {
        let key_bytes = (idx as u32).to_le_bytes();
        let val_bytes = encode_protected_prefix_bytes(prefix);
        let mut p_cmd = vec![
            "map".into(),
            "update".into(),
            "pinned".into(),
            format!("{pin}/PROTECTED_PREFIXES"),
            "key".into(),
            "hex".into(),
        ];
        p_cmd.extend(key_bytes.iter().map(|b| format!("{b:02x}")));
        p_cmd.push("value".into());
        p_cmd.push("hex".into());
        p_cmd.extend(val_bytes.iter().map(|b| format!("{b:02x}")));
        cmds.push(p_cmd);
    }

    cmds
}

/// Pure-Rust ELF64 header & section-name inspector for `bpfel-unknown-none` binaries.
pub fn inspect_bpf_elf(bytes: &[u8]) -> Result<BpfElfInspection> {
    if bytes.len() < 64 {
        bail!(
            "file too small ({} bytes) to be a valid ELF64 header",
            bytes.len()
        );
    }
    if bytes[0..4] != ELF_MAGIC {
        bail!("invalid ELF magic bytes");
    }
    let little_endian_64 = bytes[4] == ELFCLASS64 && bytes[5] == ELFDATA2LSB;
    if !little_endian_64 {
        bail!("expected 64-bit little-endian ELF (bpfel-unknown-none)");
    }

    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    let e_shoff = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    let e_shentsize = u16::from_le_bytes([bytes[58], bytes[59]]) as usize;
    let e_shnum = u16::from_le_bytes([bytes[60], bytes[61]]);
    let e_shstrndx = u16::from_le_bytes([bytes[62], bytes[63]]) as usize;

    let mut lsm_sections = Vec::new();
    let mut has_maps_section = false;

    if e_shoff > 0 && e_shentsize >= 64 && (e_shnum as usize) > e_shstrndx {
        let shstr_hdr_off = e_shoff + e_shstrndx * e_shentsize;
        if shstr_hdr_off + 64 <= bytes.len() {
            let strtab_off = u64::from_le_bytes(
                bytes[shstr_hdr_off + 24..shstr_hdr_off + 32]
                    .try_into()
                    .unwrap(),
            ) as usize;
            let strtab_size = u64::from_le_bytes(
                bytes[shstr_hdr_off + 32..shstr_hdr_off + 40]
                    .try_into()
                    .unwrap(),
            ) as usize;

            if strtab_off.saturating_add(strtab_size) <= bytes.len() {
                let strtab = &bytes[strtab_off..strtab_off + strtab_size];
                for idx in 0..(e_shnum as usize) {
                    let hdr_off = e_shoff + idx * e_shentsize;
                    if hdr_off + 64 > bytes.len() {
                        break;
                    }
                    let name_off =
                        u32::from_le_bytes(bytes[hdr_off..hdr_off + 4].try_into().unwrap())
                            as usize;
                    if name_off < strtab.len() {
                        let end = strtab[name_off..]
                            .iter()
                            .position(|&b| b == 0)
                            .map(|p| name_off + p)
                            .unwrap_or(strtab.len());
                        if let Ok(sec_name) = std::str::from_utf8(&strtab[name_off..end]) {
                            if sec_name == "lsm" || sec_name.starts_with("lsm/") {
                                lsm_sections.push(sec_name.to_string());
                            } else if sec_name == "maps" || sec_name == ".maps" {
                                has_maps_section = true;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(BpfElfInspection {
        machine_bpf: e_machine == EM_BPF,
        little_endian_64,
        section_count: e_shnum,
        lsm_sections,
        has_maps_section,
    })
}

#[derive(Debug, Clone)]
pub struct VerifierCapabilities {
    pub btf_vmlinux: bool,
    pub bpf_fs_mounted: bool,
    pub bpf_lsm_enabled: bool,
    pub ublk_control_present: bool,
    pub guard_miscdev_present: bool,
    pub ebpf_object_installed: bool,
}

impl VerifierCapabilities {
    pub fn probe() -> Self {
        let btf_vmlinux = Path::new("/sys/kernel/btf/vmlinux").exists();
        let bpf_fs_mounted = Path::new("/sys/fs/bpf").exists();
        let bpf_lsm_enabled = fs::read_to_string("/sys/kernel/security/lsm")
            .map(|s| s.split(',').any(|m| m.trim() == "bpf"))
            .unwrap_or(false);
        let ublk_control_present =
            Path::new("/dev/ublk-control").exists() || Path::new("/sys/module/ublk_drv").exists();
        let guard_miscdev_present = Path::new("/dev/achrust_guard").exists();
        let ebpf_object_installed = Path::new("/usr/lib/achrust/ebpf/achrust-ebpf-lsm").exists();
        Self {
            btf_vmlinux,
            bpf_fs_mounted,
            bpf_lsm_enabled,
            ublk_control_present,
            guard_miscdev_present,
            ebpf_object_installed,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Commands::Audit) {
        Commands::Audit => {
            let caps = VerifierCapabilities::probe();
            println!("=== achrust-ebpf-guard (Aya eBPF LSM & Hybrid Isolation Readiness) ===");
            println!(
                "  Kernel BTF (/sys/kernel/btf/vmlinux) : {}",
                yes_no(caps.btf_vmlinux)
            );
            println!(
                "  BPF filesystem (/sys/fs/bpf)         : {}",
                yes_no(caps.bpf_fs_mounted)
            );
            println!(
                "  BPF LSM hook active                  : {}",
                yes_no(caps.bpf_lsm_enabled)
            );
            println!(
                "  ublk userspace block ABI             : {}",
                yes_no(caps.ublk_control_present)
            );
            println!(
                "  Ring 0 /dev/achrust_guard telemetry  : {}",
                yes_no(caps.guard_miscdev_present)
            );
            println!(
                "  Compiled Aya LSM ELF installed       : {}",
                yes_no(caps.ebpf_object_installed)
            );
        }
        Commands::DefaultPolicy => {
            let policy = IsolationPolicy::default();
            println!("{}", toml::to_string_pretty(&policy)?);
        }
        Commands::CompilePolicy {
            policy,
            updater_pid,
        } => {
            let pol = if let Some(path) = policy {
                let raw = fs::read_to_string(&path)
                    .with_context(|| format!("failed to read policy file {}", path.display()))?;
                toml::from_str(&raw)?
            } else {
                IsolationPolicy::default()
            };
            let compiled = compile_policy(&pol, updater_pid)?;
            let report = CompiledPolicyReport {
                abi_version: compiled.config.abi_version,
                flags: compiled.config.flags,
                enforcing: compiled.config.is_enforcing(),
                blocks_kmods: compiled.config.blocks_kmods(),
                trusted_updater_pid: compiled.config.trusted_updater_pid,
                protected_prefixes: compiled
                    .prefixes
                    .iter()
                    .map(|p| {
                        let s = std::str::from_utf8(&p.bytes[..p.len as usize])
                            .unwrap_or("")
                            .to_string();
                        CompiledPrefixEntry {
                            path: s,
                            len: p.len,
                            flags: p.flags,
                            fnv1a_hash: format!("{:#018x}", p.hash),
                        }
                    })
                    .collect(),
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::Simulate {
            path,
            write,
            unlink,
            uid,
            pid,
            updater_pid,
        } => {
            let compiled = compile_policy(&IsolationPolicy::default(), updater_pid)?;
            let verdict = simulate_access(&compiled, &path, write, unlink, uid, pid);
            println!(
                "Verdict: {} | {}",
                if verdict.allowed { "ALLOW" } else { "DENY" },
                verdict.reason
            );
        }
        Commands::VerifyElf { path } => {
            let bytes = fs::read(&path)
                .with_context(|| format!("failed to read ELF object {}", path.display()))?;
            let info = inspect_bpf_elf(&bytes)?;
            println!("=== Aya eBPF ELF Inspection: {} ===", path.display());
            println!("  EM_BPF (247)     : {}", info.machine_bpf);
            println!("  ELF64 LE         : {}", info.little_endian_64);
            println!("  Sections         : {}", info.section_count);
            println!("  Maps section     : {}", info.has_maps_section);
            println!("  LSM hook sections: {:?}", info.lsm_sections);
            if !info.machine_bpf || info.lsm_sections.is_empty() {
                bail!("ELF object is not a valid AchrustOS Aya eBPF LSM binary");
            }
        }
        Commands::Attach {
            elf,
            policy,
            pin_dir,
            updater_pid,
            dry_run,
        } => {
            let pol = if let Some(path) = policy {
                let raw = fs::read_to_string(&path)
                    .with_context(|| format!("failed to read policy file {}", path.display()))?;
                toml::from_str(&raw)?
            } else {
                IsolationPolicy::default()
            };
            let compiled = compile_policy(&pol, updater_pid)?;
            let cmds = plan_bpftool_attach_commands(&elf, &pin_dir, &compiled);

            if dry_run {
                println!(
                    "[achrust-ebpf-guard] dry-run attach plan ({} bpftool commands for {} prefixes):",
                    cmds.len(),
                    compiled.prefixes.len()
                );
                for c in &cmds {
                    let preview: String = c.iter().take(12).cloned().collect::<Vec<_>>().join(" ");
                    println!("  bpftool {preview} ...");
                }
                return Ok(());
            }

            let caps = VerifierCapabilities::probe();
            if !caps.btf_vmlinux || !caps.bpf_lsm_enabled || !caps.bpf_fs_mounted {
                eprintln!(
                    "[achrust-ebpf-guard] kernel lacks BTF/BPF-LSM/bpffs (btf={}, lsm={}, bpffs={}); skipping live attach.",
                    caps.btf_vmlinux, caps.bpf_lsm_enabled, caps.bpf_fs_mounted
                );
                return Ok(());
            }
            if !elf.exists() {
                eprintln!(
                    "[achrust-ebpf-guard] compiled eBPF ELF missing at {}; skipping live attach.",
                    elf.display()
                );
                return Ok(());
            }

            let bytes = fs::read(&elf)?;
            let info = inspect_bpf_elf(&bytes)?;
            if !info.machine_bpf || info.lsm_sections.is_empty() {
                bail!("refusing to load invalid eBPF ELF at {}", elf.display());
            }

            if pin_dir.exists() {
                let _ = fs::remove_dir_all(&pin_dir);
            }
            fs::create_dir_all(&pin_dir)?;

            for args in &cmds {
                let status = std::process::Command::new("bpftool")
                    .args(args)
                    .status()
                    .context("failed to execute `bpftool` (install Arch `bpf` package)")?;
                if !status.success() {
                    bail!(
                        "bpftool {:?} failed with {status}",
                        &args[..args.len().min(4)]
                    );
                }
            }
            println!(
                "[achrust-ebpf-guard] attached {} LSM hooks & populated {} protected prefixes in {}",
                info.lsm_sections.len(),
                compiled.prefixes.len(),
                pin_dir.display()
            );
        }
        Commands::Detach { pin_dir, dry_run } => {
            if dry_run {
                println!(
                    "[achrust-ebpf-guard] dry-run detach: would remove pinned BPF dir {}",
                    pin_dir.display()
                );
                return Ok(());
            }
            if pin_dir.exists() {
                fs::remove_dir_all(&pin_dir)?;
                println!(
                    "[achrust-ebpf-guard] detached & removed {}",
                    pin_dir.display()
                );
            }
        }
    }
    Ok(())
}

fn yes_no(v: bool) -> &'static str {
    if v { "READY" } else { "MISSING" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_default_policy_toml() {
        let policy = IsolationPolicy::default();
        let encoded = toml::to_string_pretty(&policy).unwrap();
        let decoded: IsolationPolicy = toml::from_str(&encoded).unwrap();
        assert_eq!(policy, decoded);
        assert!(decoded.protected_paths.contains(&"/.snapshots".to_string()));
    }

    #[test]
    fn simulates_lsm_protection_for_snapshots_and_trusted_updater() {
        let compiled = compile_policy(&IsolationPolicy::default(), 777).unwrap();

        let denied_user = simulate_access(
            &compiled,
            "/.snapshots/pre-upgrade-123/etc/passwd",
            true,
            false,
            1000,
            500,
        );
        assert!(!denied_user.allowed);

        let allowed_updater = simulate_access(&compiled, "/boot/limine.conf", true, false, 0, 777);
        assert!(allowed_updater.allowed);

        let allowed_home =
            simulate_access(&compiled, "/home/dev/notes.txt", true, false, 1000, 500);
        assert!(allowed_home.allowed);
    }

    #[test]
    fn validates_synthetic_bpf_elf_header_and_lsm_sections() {
        // Construct a minimal valid 64-bit LE EM_BPF ELF with `.shstrtab`, `.maps`, and `lsm/file_open`.
        let strtab: &[u8] = b"\0.shstrtab\0.maps\0lsm/file_open\0";
        let strtab_off = 64usize;
        let shoff = strtab_off + strtab.len();
        let mut buf = vec![0u8; shoff + 4 * 64];

        // ELF64 header
        buf[0..4].copy_from_slice(&ELF_MAGIC);
        buf[4] = ELFCLASS64;
        buf[5] = ELFDATA2LSB;
        buf[6] = 1;
        buf[18..20].copy_from_slice(&EM_BPF.to_le_bytes());
        buf[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
        buf[58..60].copy_from_slice(&64u16.to_le_bytes());
        buf[60..62].copy_from_slice(&4u16.to_le_bytes());
        buf[62..64].copy_from_slice(&1u16.to_le_bytes());

        // Copy string table
        buf[strtab_off..strtab_off + strtab.len()].copy_from_slice(strtab);

        // Section 1: .shstrtab (name_off = 1)
        let s1 = shoff + 64;
        buf[s1..s1 + 4].copy_from_slice(&1u32.to_le_bytes());
        buf[s1 + 24..s1 + 32].copy_from_slice(&(strtab_off as u64).to_le_bytes());
        buf[s1 + 32..s1 + 40].copy_from_slice(&(strtab.len() as u64).to_le_bytes());

        // Section 2: .maps (name_off = 11)
        let s2 = shoff + 128;
        buf[s2..s2 + 4].copy_from_slice(&11u32.to_le_bytes());

        // Section 3: lsm/file_open (name_off = 17)
        let s3 = shoff + 192;
        buf[s3..s3 + 4].copy_from_slice(&17u32.to_le_bytes());

        let info = inspect_bpf_elf(&buf).unwrap();
        assert!(info.machine_bpf);
        assert!(info.has_maps_section);
        assert_eq!(info.lsm_sections, vec!["lsm/file_open"]);
    }

    #[test]
    fn plans_bpftool_attach_and_binary_map_updates() {
        let compiled = compile_policy(&IsolationPolicy::default(), 99).unwrap();
        let cmds = plan_bpftool_attach_commands(
            Path::new("/usr/lib/achrust/ebpf/achrust-ebpf-lsm"),
            Path::new("/sys/fs/bpf/achrust"),
            &compiled,
        );
        // 1 loadall + 1 POLICY_CONFIG + N PROTECTED_PREFIXES
        assert_eq!(cmds.len(), 2 + compiled.prefixes.len());
        assert_eq!(cmds[0][0], "prog");
        assert_eq!(cmds[0][1], "loadall");
        assert_eq!(cmds[1][3], "/sys/fs/bpf/achrust/POLICY_CONFIG");
        assert_eq!(encode_policy_config_bytes(&compiled.config).len(), 16);
        assert_eq!(
            encode_protected_prefix_bytes(&compiled.prefixes[0]).len(),
            80
        );
    }
}
