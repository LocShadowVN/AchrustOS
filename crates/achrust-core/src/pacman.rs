//! Pure-Rust Arch Linux ALPM local database parser and update summary helpers.
//!
//! Reads `/var/lib/pacman/local/*/desc` directly without requiring C `libalpm.so`
//! at compile time, ensuring portable compilation and unit testing across Linux hosts.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed_size: u64,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageUpdate {
    pub name: String,
    pub old_version: String,
    pub new_version: String,
    pub is_kernel: bool,
}

/// Scans `/var/lib/pacman/local` (or custom root) and returns installed packages sorted by name.
pub fn read_local_alpm_db(local_db_dir: &Path) -> Result<Vec<InstalledPackage>> {
    if !local_db_dir.exists() {
        return Ok(Vec::new());
    }
    let mut pkgs = Vec::new();
    for entry in fs::read_dir(local_db_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let desc_path = entry.path().join("desc");
        if let Ok(content) = fs::read_to_string(desc_path)
            && let Some(pkg) = parse_alpm_desc(&content)
        {
            pkgs.push(pkg);
        }
    }
    pkgs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(pkgs)
}

/// Parses an Arch Linux ALPM `desc` file.
pub fn parse_alpm_desc(content: &str) -> Option<InstalledPackage> {
    let mut name = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut installed_size = 0u64;
    let mut reason_dep = false;

    let mut current_section = "";
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            current_section = "";
            continue;
        }
        if line.starts_with('%') && line.ends_with('%') {
            current_section = line;
            continue;
        }
        match current_section {
            "%NAME%" => name = line.to_string(),
            "%VERSION%" => version = line.to_string(),
            "%DESC%" => description = line.to_string(),
            "%SIZE%" => installed_size = line.parse::<u64>().unwrap_or(0),
            "%REASON%" => reason_dep = line == "1",
            _ => {}
        }
    }

    if name.is_empty() {
        return None;
    }

    Some(InstalledPackage {
        name,
        version,
        description,
        installed_size,
        explicit: !reason_dep,
    })
}

/// Parses output from `checkupdates` or `pacman -Qu` (`pkg old_ver -> new_ver`).
pub fn parse_checkupdates_output(output: &str) -> Vec<PackageUpdate> {
    let mut updates = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "->" {
            let name = parts[0].to_string();
            let is_kernel = name == "linux"
                || name.starts_with("linux-")
                || name == "systemd"
                || name == "btrfs-progs"
                || name == "limine";
            updates.push(PackageUpdate {
                name,
                old_version: parts[1].to_string(),
                new_version: parts[3].to_string(),
                is_kernel,
            });
        }
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_alpm_desc_and_checkupdates() {
        let desc = "\
%NAME%
linux-achrust

%VERSION%
6.12.10-1

%DESC%
AchrustOS Hybrid Rust Linux Kernel

%SIZE%
142500000
";
        let pkg = parse_alpm_desc(desc).unwrap();
        assert_eq!(pkg.name, "linux-achrust");
        assert_eq!(pkg.version, "6.12.10-1");
        assert!(pkg.explicit);
        assert_eq!(pkg.installed_size, 142_500_000);

        let updates = parse_checkupdates_output(
            "linux-achrust 6.12.10-1 -> 6.12.11-1\nplasma-desktop 6.2.4-1 -> 6.2.5-1\n",
        );
        assert_eq!(updates.len(), 2);
        assert!(updates[0].is_kernel);
        assert!(!updates[1].is_kernel);
    }
}
