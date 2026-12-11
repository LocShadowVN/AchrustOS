// SPDX-License-Identifier: GPL-3.0-only
//! Transactional Btrfs snapshot + Arch/AUR upgrade engine with live streaming
//! output, atomic Limine refresh, and automatic snapshot recovery on failure.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use achrust_core::Result;
use achrust_core::btrfs::{self, BtrfsSnapshot, SnapshotKind};
use achrust_core::exec::{CommandRunner, CommandSpec, StreamLine};
use achrust_core::pacman::{self, PackageUpdate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdaterConfig {
    pub root_subvol: PathBuf,
    pub snapshots_dir: PathBuf,
    pub btrfs_top_mount: String,
    pub limine_conf_path: PathBuf,
    pub keep_snapshots: usize,
    pub include_aur: bool,
    pub auto_rollback_on_failure: bool,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            root_subvol: PathBuf::from("/"),
            snapshots_dir: PathBuf::from("/.snapshots"),
            btrfs_top_mount: "/mnt/btrfs-top".to_string(),
            limine_conf_path: PathBuf::from("/boot/limine.conf"),
            keep_snapshots: 10,
            include_aur: true,
            auto_rollback_on_failure: true,
        }
    }
}

/// Real-time progress & log event streamed to CLI or Slint UI.
#[derive(Debug, Clone)]
pub struct UpdaterProgress {
    pub percent: f32,
    pub stage: String,
    pub line: String,
    pub is_stderr: bool,
}

/// Persistent transaction recovery record written to `/.snapshots/last-transaction.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecoveryManifest {
    pub pre_snapshot_id: String,
    pub post_snapshot_id: Option<String>,
    pub started_unix: u64,
    pub status: String,
    pub auto_rolled_back: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpgradeReport {
    pub pre_snapshot: BtrfsSnapshot,
    pub post_snapshot: Option<BtrfsSnapshot>,
    pub pruned_snapshots: Vec<String>,
    pub auto_rolled_back: bool,
    pub steps_log: Vec<String>,
}

/// Checks pending Arch repository updates using `checkupdates` (read-only, safe without root).
pub fn check_pending_updates(runner: &dyn CommandRunner) -> Vec<PackageUpdate> {
    let spec = CommandSpec::new("checkupdates", Vec::<String>::new());
    match runner.run(&spec) {
        Ok(out) => pacman::parse_checkupdates_output(&out.stdout),
        Err(_) => Vec::new(),
    }
}

/// Executes a transactional upgrade (convenience wrapper over streaming engine).
#[allow(dead_code)]
pub fn run_transactional_upgrade(
    runner: &dyn CommandRunner,
    cfg: &UpdaterConfig,
) -> Result<UpgradeReport> {
    let mut noop = |_ev: UpdaterProgress| {};
    run_transactional_upgrade_streaming(runner, cfg, true, &mut noop)
}

/// Executes a full transactional upgrade with live streaming stdout/stderr,
/// Limine snapshot manifest refresh, and automatic Btrfs rollback on failure.
pub fn run_transactional_upgrade_streaming(
    runner: &dyn CommandRunner,
    cfg: &UpdaterConfig,
    dry_run: bool,
    on_progress: &mut dyn FnMut(UpdaterProgress),
) -> Result<UpgradeReport> {
    let mut steps_log = Vec::new();
    let started_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut emit = |percent: f32, stage: &str, line: String, is_stderr: bool| {
        steps_log.push(line.clone());
        on_progress(UpdaterProgress {
            percent,
            stage: stage.to_string(),
            line,
            is_stderr,
        });
    };

    // [1/5] Pre-upgrade read-only Btrfs snapshot
    emit(
        10.0,
        "Pre-Upgrade Snapshot",
        "[1/5] Creating read-only pre-upgrade Btrfs snapshot of `@`...".into(),
        false,
    );
    let pre = btrfs::create_snapshot(
        runner,
        &cfg.root_subvol,
        &cfg.snapshots_dir,
        SnapshotKind::PreUpgrade,
        "system",
        true,
    )?;
    emit(
        20.0,
        "Pre-Upgrade Snapshot",
        format!("[1/5] Created pre-upgrade Btrfs snapshot: {}", pre.id),
        false,
    );

    if !dry_run {
        let _ = write_recovery_manifest(
            &cfg.snapshots_dir,
            &RecoveryManifest {
                pre_snapshot_id: pre.id.clone(),
                post_snapshot_id: None,
                started_unix,
                status: "in-progress".into(),
                auto_rolled_back: false,
                detail: "pacman/AUR upgrade in progress".into(),
            },
        );
    }

    // [2/5] System upgrade (`pacman -Syu --noconfirm` + optional `paru -Sua --noconfirm`)
    let pac_cmd = CommandSpec::new("pacman", ["-Syu", "--noconfirm"]);
    emit(
        35.0,
        "System Upgrade (pacman)",
        format!("[2/5] Running: {}", pac_cmd.display_line()),
        false,
    );

    let mut upgrade_res =
        run_streamed_cmd(runner, &pac_cmd, 45.0, "System Upgrade (pacman)", &mut emit);

    if upgrade_res.is_ok() && cfg.include_aur {
        let aur_cmd = CommandSpec::new("paru", ["-Sua", "--noconfirm"]);
        emit(
            60.0,
            "AUR Sync (paru)",
            format!("[2b/5] Running AUR sync: {}", aur_cmd.display_line()),
            false,
        );
        upgrade_res = run_streamed_cmd(runner, &aur_cmd, 65.0, "AUR Sync (paru)", &mut emit);
    }

    // Automatic Btrfs rollback if package transaction failed
    if let Err(err) = upgrade_res {
        emit(
            70.0,
            "Upgrade Failed",
            format!("[ERROR] Upgrade failed: {err}"),
            true,
        );

        if cfg.auto_rollback_on_failure {
            emit(
                80.0,
                "Auto-Rollback",
                format!(
                    "[RECOVERY] Triggering automatic Btrfs rollback to `{}`...",
                    pre.id
                ),
                true,
            );
            let archive_tag = format!("failed-{started_unix}");
            let rb_steps = execute_rollback_streaming(
                runner,
                &cfg.btrfs_top_mount,
                &pre.id,
                &archive_tag,
                &mut |ev| emit(ev.percent, &ev.stage, ev.line, ev.is_stderr),
            )?;
            if !dry_run {
                let _ = write_recovery_manifest(
                    &cfg.snapshots_dir,
                    &RecoveryManifest {
                        pre_snapshot_id: pre.id.clone(),
                        post_snapshot_id: None,
                        started_unix,
                        status: "rolled-back".into(),
                        auto_rolled_back: true,
                        detail: format!("Recovered after error: {err} ({} steps)", rb_steps.len()),
                    },
                );
            }
            emit(
                100.0,
                "Recovered via Snapshot",
                format!(
                    "[RECOVERY COMPLETE] Root restored to `{}` ({} rollback ops). Reboot to activate clean root.",
                    pre.id,
                    rb_steps.len()
                ),
                false,
            );
            return Ok(UpgradeReport {
                pre_snapshot: pre,
                post_snapshot: None,
                pruned_snapshots: Vec::new(),
                auto_rolled_back: true,
                steps_log,
            });
        }

        return Err(err);
    }

    // [3/5] Post-upgrade snapshot
    emit(
        75.0,
        "Post-Upgrade Snapshot",
        "[3/5] Creating post-upgrade Btrfs snapshot...".into(),
        false,
    );
    let post = btrfs::create_snapshot(
        runner,
        &cfg.root_subvol,
        &cfg.snapshots_dir,
        SnapshotKind::PostUpgrade,
        "system",
        true,
    )?;
    emit(
        82.0,
        "Post-Upgrade Snapshot",
        format!("[3/5] Created post-upgrade Btrfs snapshot: {}", post.id),
        false,
    );

    // [4/5] Refresh Limine boot entries atomically
    let mut existing = btrfs::list_snapshots(&cfg.snapshots_dir).unwrap_or_default();
    if !existing.iter().any(|s| s.id == pre.id) {
        existing.insert(0, pre.clone());
    }
    let limine_cfg = btrfs::generate_limine_config("AUTO", None, "linux-achrust", &existing, 8);
    if !dry_run && cfg.limine_conf_path.parent().is_some_and(Path::exists) {
        let tmp = cfg.limine_conf_path.with_extension("conf.tmp");
        fs::write(&tmp, &limine_cfg)?;
        fs::rename(&tmp, &cfg.limine_conf_path)?;
        emit(
            90.0,
            "Limine Boot Manifest",
            format!(
                "[4/5] Atomically updated {} ({} bytes, {} snapshot entries)",
                cfg.limine_conf_path.display(),
                limine_cfg.len(),
                existing.len().min(8)
            ),
            false,
        );
    } else {
        emit(
            90.0,
            "Limine Boot Manifest",
            format!(
                "[4/5] Generated Limine boot manifest ({} bytes, {} snapshot entries)",
                limine_cfg.len(),
                existing.len().min(8)
            ),
            false,
        );
    }

    // [5/5] Retention pruning
    let pruned = btrfs::prune_snapshots(runner, &existing, cfg.keep_snapshots)?;
    emit(
        100.0,
        "Complete",
        format!(
            "[5/5] Snapshot retention complete (pruned {} old snapshots).",
            pruned.len()
        ),
        false,
    );

    if !dry_run {
        let _ = write_recovery_manifest(
            &cfg.snapshots_dir,
            &RecoveryManifest {
                pre_snapshot_id: pre.id.clone(),
                post_snapshot_id: Some(post.id.clone()),
                started_unix,
                status: "succeeded".into(),
                auto_rolled_back: false,
                detail: format!("Pruned {} old snapshots", pruned.len()),
            },
        );
    }

    Ok(UpgradeReport {
        pre_snapshot: pre,
        post_snapshot: Some(post),
        pruned_snapshots: pruned,
        auto_rolled_back: false,
        steps_log,
    })
}

fn run_streamed_cmd<F>(
    runner: &dyn CommandRunner,
    spec: &CommandSpec,
    pct: f32,
    stage: &str,
    emit: &mut F,
) -> Result<()>
where
    F: FnMut(f32, &str, String, bool),
{
    let mut cb = |sl: StreamLine| {
        emit(pct, stage, format!("    {}", sl.line), sl.is_stderr);
    };
    runner.run_streaming(spec, &mut cb)?;
    Ok(())
}

/// Plans and executes a Btrfs root rollback to `snapshot_id`.
#[allow(dead_code)]
pub fn execute_rollback(
    runner: &dyn CommandRunner,
    btrfs_top_mount: &str,
    snapshot_id: &str,
    archive_suffix: &str,
) -> Result<Vec<String>> {
    let mut noop = |_ev: UpdaterProgress| {};
    execute_rollback_streaming(
        runner,
        btrfs_top_mount,
        snapshot_id,
        archive_suffix,
        &mut noop,
    )
}

/// Plans and executes a Btrfs root rollback with live streaming progress updates.
pub fn execute_rollback_streaming(
    runner: &dyn CommandRunner,
    btrfs_top_mount: &str,
    snapshot_id: &str,
    archive_suffix: &str,
    on_progress: &mut dyn FnMut(UpdaterProgress),
) -> Result<Vec<String>> {
    let cmds = btrfs::plan_rollback_commands(btrfs_top_mount, snapshot_id, archive_suffix)?;
    let mut log = Vec::new();
    let total = cmds.len().max(1) as f32;

    for (idx, cmd) in cmds.iter().enumerate() {
        let pct = 80.0 + ((idx as f32 + 1.0) / total) * 18.0;
        let line = format!(
            "rollback [{}/{}]: {}",
            idx + 1,
            cmds.len(),
            cmd.display_line()
        );
        on_progress(UpdaterProgress {
            percent: pct,
            stage: "Btrfs Rollback".into(),
            line: line.clone(),
            is_stderr: false,
        });
        runner.run_streaming(cmd, &mut |sl| {
            on_progress(UpdaterProgress {
                percent: pct,
                stage: "Btrfs Rollback".into(),
                line: format!("    {}", sl.line),
                is_stderr: sl.is_stderr,
            });
        })?;
        log.push(cmd.display_line());
    }
    Ok(log)
}

fn write_recovery_manifest(snapshots_dir: &Path, manifest: &RecoveryManifest) -> Result<()> {
    if !snapshots_dir.exists() {
        return Ok(());
    }
    let path = snapshots_dir.join("last-transaction.json");
    let json = serde_json::to_string_pretty(manifest)?;
    fs::write(path, json)?;
    Ok(())
}

/// Counts installed Arch packages from local ALPM database.
pub fn count_installed_packages(local_db: &Path) -> usize {
    pacman::read_local_alpm_db(local_db)
        .map(|v| v.len())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use achrust_core::AchrustError;
    use achrust_core::exec::{CommandOutput, DryRunRunner};
    use std::sync::Mutex;

    struct FailingPacmanRunner {
        commands: Mutex<Vec<String>>,
    }

    impl FailingPacmanRunner {
        fn new() -> Self {
            Self {
                commands: Mutex::new(Vec::new()),
            }
        }
    }

    impl CommandRunner for FailingPacmanRunner {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
            self.commands.lock().unwrap().push(spec.display_line());
            if spec.program == "pacman" {
                return Err(AchrustError::CommandFailed {
                    cmd: spec.display_line(),
                    code: Some(1),
                    stderr: "simulated mirror failure".into(),
                });
            }
            Ok(CommandOutput {
                status_code: 0,
                stdout: format!("[ok] {}", spec.display_line()),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn transactional_upgrade_dry_run_creates_pre_and_post_snapshots() {
        let runner = DryRunRunner::new();
        let cfg = UpdaterConfig {
            snapshots_dir: PathBuf::from("/tmp/achrust-nonexistent-snaps"),
            include_aur: true,
            ..Default::default()
        };
        let mut pcts = Vec::new();
        let report = run_transactional_upgrade_streaming(&runner, &cfg, true, &mut |ev| {
            pcts.push(ev.percent)
        })
        .unwrap();
        assert!(report.pre_snapshot.id.starts_with("pre-upgrade-"));
        assert!(report.post_snapshot.is_some());
        assert!(!report.auto_rolled_back);
        assert_eq!(*pcts.last().unwrap(), 100.0);

        let cmds = runner.commands();
        assert_eq!(cmds.len(), 4);
        assert!(cmds[0].starts_with("btrfs subvolume snapshot -r"));
        assert_eq!(cmds[1], "pacman -Syu --noconfirm");
        assert_eq!(cmds[2], "paru -Sua --noconfirm");
        assert!(cmds[3].starts_with("btrfs subvolume snapshot -r"));
    }

    #[test]
    fn automatically_rolls_back_to_pre_snapshot_when_pacman_fails() {
        let runner = FailingPacmanRunner::new();
        let cfg = UpdaterConfig {
            snapshots_dir: PathBuf::from("/tmp/achrust-nonexistent-snaps"),
            auto_rollback_on_failure: true,
            ..Default::default()
        };
        let report =
            run_transactional_upgrade_streaming(&runner, &cfg, true, &mut |_ev| {}).unwrap();
        assert!(report.auto_rolled_back);
        assert!(report.post_snapshot.is_none());

        let cmds = runner.commands.lock().unwrap().clone();
        // 1: pre-snapshot, 2: pacman (fails), 3: mv @ -> @broken-..., 4: btrfs snapshot restore
        assert_eq!(cmds.len(), 4);
        assert!(cmds[2].starts_with("mv /mnt/btrfs-top/@ /mnt/btrfs-top/@broken-failed-"));
        assert!(
            cmds[3].starts_with("btrfs subvolume snapshot /mnt/btrfs-top/@snapshots/pre-upgrade-")
        );
    }
}
