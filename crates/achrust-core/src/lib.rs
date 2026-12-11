//! Core system primitives for AchrustOS.
//!
//! Provides pure-Rust hardware introspection, Btrfs subvolume and snapshot
//! orchestration, hybrid monolithic-mitigation (Rust-for-Linux / `sched_ext` /
//! `ublk` / `eBPF`) auditing, sysctl/zram tuning, and Arch ALPM DB parsing.

pub mod btrfs;
pub mod exec;
pub mod hardware;
pub mod isolation;
pub mod pacman;
pub mod sysctl;

use thiserror::Error;

/// Unified error type for AchrustOS core operations.
#[derive(Debug, Error)]
pub enum AchrustError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("command `{cmd}` failed with exit code {code:?}: {stderr}")]
    CommandFailed {
        cmd: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("snapshot error: {0}")]
    Snapshot(String),

    #[error("serialization error: {0}")]
    SerdeJson(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, AchrustError>;
