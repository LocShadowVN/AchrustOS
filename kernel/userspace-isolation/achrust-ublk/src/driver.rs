// SPDX-License-Identifier: GPL-3.0-only
//! `ublk` queue dispatch engine & kernel control plane readiness inspector.

use std::path::Path;
use std::sync::Arc;

use serde::Serialize;

use crate::backend::{BackendStats, BlockBackend};
use crate::uapi::{
    UBLK_F_CMD_IOCTL_ENCODE, UBLK_F_USER_RECOVERY, UBLK_F_USER_RECOVERY_REISSUE,
    UBLK_IO_OP_DISCARD, UBLK_IO_OP_FLUSH, UBLK_IO_OP_READ, UBLK_IO_OP_WRITE,
    UBLK_IO_OP_WRITE_ZEROES, UBLK_S_DEV_LIVE, UblkParamBasic, UblksrvCtrlDevInfo, UblksrvIoDesc,
};

const EIO: i32 = -5;
const EINVAL: i32 = -22;
const EROFS: i32 = -30;
const EOPNOTSUPP: i32 = -95;

/// Configuration for a Ring 3 `achrust-ublk` device instance.
#[derive(Debug, Clone, Serialize)]
pub struct UblkDeviceConfig {
    pub dev_id: i32,
    pub nr_hw_queues: u16,
    pub queue_depth: u16,
    pub max_io_buf_bytes: u32,
    pub readonly: bool,
    pub user_recovery: bool,
}

impl Default for UblkDeviceConfig {
    fn default() -> Self {
        Self {
            dev_id: -1, // auto-allocate by kernel ublk_drv
            nr_hw_queues: 2,
            queue_depth: 128,
            max_io_buf_bytes: 512 * 1024,
            readonly: false,
            user_recovery: true,
        }
    }
}

/// Host kernel `ublk` subsystem probe result.
#[derive(Debug, Clone, Serialize)]
pub struct UblkKernelProbe {
    pub control_dev_exists: bool,
    pub module_loaded: bool,
    pub io_uring_supported: bool,
    pub ready_for_live_attach: bool,
}

impl UblkKernelProbe {
    pub fn probe() -> Self {
        let control_dev_exists = Path::new("/dev/ublk-control").exists();
        let module_loaded = Path::new("/sys/module/ublk_drv").exists() || control_dev_exists;
        let io_uring_supported = Path::new("/proc/sys/kernel/io_uring_disabled").exists()
            || Path::new("/sys/kernel/btf/vmlinux").exists();
        Self {
            control_dev_exists,
            module_loaded,
            io_uring_supported,
            ready_for_live_attach: control_dev_exists,
        }
    }
}

/// Ring 3 queue request dispatcher translating `UblksrvIoDesc` into safe Rust backend calls.
pub struct UblkQueueEngine {
    config: UblkDeviceConfig,
    backend: Arc<dyn BlockBackend>,
}

impl UblkQueueEngine {
    pub fn new(config: UblkDeviceConfig, backend: Arc<dyn BlockBackend>) -> Self {
        Self { config, backend }
    }

    /// Builds the `UblksrvCtrlDevInfo` payload sent with `UBLK_CMD_ADD_DEV`.
    pub fn build_ctrl_dev_info(&self, pid: i32) -> UblksrvCtrlDevInfo {
        let mut flags = UBLK_F_CMD_IOCTL_ENCODE;
        if self.config.user_recovery {
            flags |= UBLK_F_USER_RECOVERY | UBLK_F_USER_RECOVERY_REISSUE;
        }
        UblksrvCtrlDevInfo {
            nr_hw_queues: self.config.nr_hw_queues,
            queue_depth: self.config.queue_depth,
            state: UBLK_S_DEV_LIVE,
            max_io_buf_bytes: self.config.max_io_buf_bytes,
            dev_id: if self.config.dev_id < 0 {
                u32::MAX
            } else {
                self.config.dev_id as u32
            },
            ublksrv_pid: pid,
            flags,
            ..Default::default()
        }
    }

    /// Builds the `UblkParamBasic` geometry descriptor sent with `UBLK_CMD_SET_PARAMS`.
    pub fn build_basic_params(&self) -> UblkParamBasic {
        UblkParamBasic::for_capacity_bytes(self.backend.capacity_bytes(), self.config.readonly)
    }

    /// Dispatches a single `UblksrvIoDesc` against the Rust storage backend, returning
    /// positive byte count on success or negative Linux errno (`-EIO`, `-EINVAL`, `-EROFS`).
    pub fn handle_io_desc(&self, desc: &UblksrvIoDesc, io_buf: &mut [u8]) -> i32 {
        let Some(offset) = desc.byte_offset() else {
            return EINVAL;
        };
        let Some(len) = desc.byte_len() else {
            return EINVAL;
        };

        match desc.op() {
            UBLK_IO_OP_READ => {
                if len > io_buf.len() {
                    return EINVAL;
                }
                match self.backend.read_at(offset, &mut io_buf[..len]) {
                    Ok(()) => len as i32,
                    Err(_) => EIO,
                }
            }
            UBLK_IO_OP_WRITE => {
                if self.config.readonly {
                    return EROFS;
                }
                if len > io_buf.len() {
                    return EINVAL;
                }
                match self.backend.write_at(offset, &io_buf[..len]) {
                    Ok(()) => len as i32,
                    Err(_) => EIO,
                }
            }
            UBLK_IO_OP_FLUSH => match self.backend.flush() {
                Ok(()) => 0,
                Err(_) => EIO,
            },
            UBLK_IO_OP_DISCARD | UBLK_IO_OP_WRITE_ZEROES => {
                if self.config.readonly {
                    return EROFS;
                }
                match self.backend.discard(offset, len) {
                    Ok(()) => 0,
                    Err(_) => EIO,
                }
            }
            _ => EOPNOTSUPP,
        }
    }

    pub fn stats(&self) -> BackendStats {
        self.backend.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{IntegrityBackend, MemoryBackend};

    #[test]
    fn dispatches_read_write_flush_discard_via_uapi_descriptors() {
        let mem = MemoryBackend::new(128 * 1024).unwrap();
        let backend = Arc::new(IntegrityBackend::new(mem).unwrap());
        let engine = UblkQueueEngine::new(UblkDeviceConfig::default(), backend);

        let mut buf = vec![0xABu8; 4096];
        let write_desc = UblksrvIoDesc {
            op_flags: u32::from(UBLK_IO_OP_WRITE),
            nr_sectors: 8,
            start_sector: 16, // byte offset 8192
            addr: 0,
        };
        assert_eq!(engine.handle_io_desc(&write_desc, &mut buf), 4096);

        let mut read_buf = vec![0u8; 4096];
        let read_desc = UblksrvIoDesc {
            op_flags: u32::from(UBLK_IO_OP_READ),
            nr_sectors: 8,
            start_sector: 16,
            addr: 0,
        };
        assert_eq!(engine.handle_io_desc(&read_desc, &mut read_buf), 4096);
        assert_eq!(read_buf, vec![0xABu8; 4096]);

        let flush_desc = UblksrvIoDesc {
            op_flags: u32::from(UBLK_IO_OP_FLUSH),
            ..Default::default()
        };
        assert_eq!(engine.handle_io_desc(&flush_desc, &mut read_buf), 0);

        let discard_desc = UblksrvIoDesc {
            op_flags: u32::from(UBLK_IO_OP_DISCARD),
            nr_sectors: 8,
            start_sector: 16,
            addr: 0,
        };
        assert_eq!(engine.handle_io_desc(&discard_desc, &mut read_buf), 0);
        assert_eq!(engine.handle_io_desc(&read_desc, &mut read_buf), 4096);
        assert_eq!(read_buf, vec![0u8; 4096]);
    }

    #[test]
    fn enforces_readonly_mode_returning_erofs() {
        let mem = Arc::new(MemoryBackend::new(64 * 1024).unwrap());
        let cfg = UblkDeviceConfig {
            readonly: true,
            ..Default::default()
        };
        let engine = UblkQueueEngine::new(cfg, mem);
        let mut buf = vec![1u8; 512];
        let write_desc = UblksrvIoDesc {
            op_flags: u32::from(UBLK_IO_OP_WRITE),
            nr_sectors: 1,
            start_sector: 0,
            addr: 0,
        };
        assert_eq!(engine.handle_io_desc(&write_desc, &mut buf), EROFS);
    }
}
