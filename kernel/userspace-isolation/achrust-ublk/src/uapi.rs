// SPDX-License-Identifier: GPL-3.0-only
//! Linux 6.12+ `ublk` (`include/uapi/linux/ublk_cmd.h`) binary ABI definitions.
//!
//! These `#[repr(C)]` layouts match the kernel's `ublk_drv` io_uring control
//! and I/O descriptor queues byte-for-byte so Ring 3 Rust storage backends can
//! service block I/O without running parser/crypto/checksum logic in Ring 0.

#![allow(dead_code)]

/// Control plane command opcodes sent to `/dev/ublk-control` via `IORING_OP_URING_CMD`.
pub const UBLK_CMD_GET_QUEUE_AFFINITY: u32 = 0x01;
pub const UBLK_CMD_GET_DEV_INFO: u32 = 0x02;
pub const UBLK_CMD_ADD_DEV: u32 = 0x04;
pub const UBLK_CMD_DEL_DEV: u32 = 0x05;
pub const UBLK_CMD_START_DEV: u32 = 0x06;
pub const UBLK_CMD_STOP_DEV: u32 = 0x07;
pub const UBLK_CMD_SET_PARAMS: u32 = 0x08;
pub const UBLK_CMD_GET_PARAMS: u32 = 0x09;
pub const UBLK_CMD_START_USER_RECOVERY: u32 = 0x10;
pub const UBLK_CMD_END_USER_RECOVERY: u32 = 0x11;

/// Data plane I/O commands sent to `/dev/ublkc<dev_id>`.
pub const UBLK_IO_FETCH_REQ: u32 = 0x20;
pub const UBLK_IO_COMMIT_AND_FETCH_REQ: u32 = 0x21;
pub const UBLK_IO_NEED_GET_DATA: u32 = 0x22;

/// Block operation codes encoded in lower 8 bits of `UblksrvIoDesc::op_flags`.
pub const UBLK_IO_OP_READ: u8 = 0;
pub const UBLK_IO_OP_WRITE: u8 = 1;
pub const UBLK_IO_OP_FLUSH: u8 = 2;
pub const UBLK_IO_OP_DISCARD: u8 = 3;
pub const UBLK_IO_OP_WRITE_SAME: u8 = 4;
pub const UBLK_IO_OP_WRITE_ZEROES: u8 = 5;

/// Feature flags for crash-isolated Ring 3 recovery.
pub const UBLK_F_SUPPORT_ZERO_COPY: u64 = 1 << 0;
pub const UBLK_F_URING_CMD_COMP_IN_TASK: u64 = 1 << 1;
pub const UBLK_F_NEED_GET_DATA: u64 = 1 << 2;
pub const UBLK_F_USER_RECOVERY: u64 = 1 << 3;
pub const UBLK_F_USER_RECOVERY_REISSUE: u64 = 1 << 4;
pub const UBLK_F_UNPRIVILEGED_DEV: u64 = 1 << 5;
pub const UBLK_F_CMD_IOCTL_ENCODE: u64 = 1 << 6;

/// Device states reported by `ublk_drv`.
pub const UBLK_S_DEV_DEAD: u16 = 0;
pub const UBLK_S_DEV_LIVE: u16 = 1;
pub const UBLK_S_DEV_QUIESCED: u16 = 2;

/// Parameter type bitmask for `UblkParams`.
pub const UBLK_PARAM_TYPE_BASIC: u32 = 1 << 0;
pub const UBLK_PARAM_TYPE_DISCARD: u32 = 1 << 1;

/// Standard 512-byte Linux block sector size.
pub const SECTOR_SIZE: usize = 512;

/// Matches `struct ublksrv_ctrl_cmd` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UblksrvCtrlCmd {
    pub dev_id: u32,
    pub queue_id: u16,
    pub len: u16,
    pub addr: u64,
    pub data: [u64; 1],
    pub dev_path_len: u16,
    pub pad: u16,
    pub reserved: u32,
}

/// Matches `struct ublksrv_ctrl_dev_info` (64 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UblksrvCtrlDevInfo {
    pub nr_hw_queues: u16,
    pub queue_depth: u16,
    pub state: u16,
    pub pad0: u16,
    pub max_io_buf_bytes: u32,
    pub dev_id: u32,
    pub ublksrv_pid: i32,
    pub pad1: u32,
    pub flags: u64,
    pub ublksrv_flags: u64,
    pub owner_uid: u32,
    pub owner_gid: u32,
    pub reserved1: u64,
    pub reserved2: u64,
}

/// Matches `struct ublksrv_io_desc` (24 bytes) mmap'd per queue tag.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UblksrvIoDesc {
    pub op_flags: u32,
    pub nr_sectors: u32,
    pub start_sector: u64,
    pub addr: u64,
}

impl UblksrvIoDesc {
    #[inline]
    pub const fn op(&self) -> u8 {
        (self.op_flags & 0xff) as u8
    }

    #[inline]
    pub const fn byte_offset(&self) -> Option<u64> {
        self.start_sector.checked_mul(SECTOR_SIZE as u64)
    }

    #[inline]
    pub const fn byte_len(&self) -> Option<usize> {
        (self.nr_sectors as usize).checked_mul(SECTOR_SIZE)
    }
}

/// Matches `struct ublksrv_io_cmd` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UblksrvIoCmd {
    pub q_id: u16,
    pub tag: u16,
    pub result: i32,
    pub addr: u64,
}

/// Matches `struct ublk_param_basic` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UblkParamBasic {
    pub attrs: u32,
    pub logical_bs_shift: u8,
    pub physical_bs_shift: u8,
    pub io_opt_shift: u8,
    pub io_min_shift: u8,
    pub max_sectors: u32,
    pub chunk_sectors: u32,
    pub dev_sectors: u64,
    pub virt_boundary_mask: u64,
}

impl UblkParamBasic {
    pub fn for_capacity_bytes(capacity_bytes: u64, readonly: bool) -> Self {
        Self {
            attrs: if readonly { 1 << 0 } else { 0 },
            logical_bs_shift: 9,   // 512 B
            physical_bs_shift: 12, // 4096 B
            io_opt_shift: 12,
            io_min_shift: 9,
            max_sectors: 1024, // 512 KiB per I/O
            chunk_sectors: 0,
            dev_sectors: capacity_bytes / (SECTOR_SIZE as u64),
            virt_boundary_mask: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn uapi_structs_match_linux_ublk_cmd_abi() {
        assert_eq!(size_of::<UblksrvCtrlCmd>(), 32);
        assert_eq!(size_of::<UblksrvCtrlDevInfo>(), 64);
        assert_eq!(size_of::<UblksrvIoDesc>(), 24);
        assert_eq!(size_of::<UblksrvIoCmd>(), 16);
        assert_eq!(size_of::<UblkParamBasic>(), 32);
    }
}
