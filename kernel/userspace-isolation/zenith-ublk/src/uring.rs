// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust Linux `x86_64` `io_uring` (SQE128 / `IORING_OP_URING_CMD`) control plane
//! for live attachment to `/dev/ublk-control` without external FFI crate dependencies.

#![allow(dead_code)]

use std::fs::OpenOptions;
use std::io;
use std::os::unix::io::AsRawFd;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::uapi::{UblksrvCtrlCmd, UblksrvCtrlDevInfo};

#[cfg(target_arch = "x86_64")]
const SYS_IO_URING_SETUP: i64 = 425;
#[cfg(target_arch = "x86_64")]
const SYS_IO_URING_ENTER: i64 = 426;

const IORING_SETUP_SQE128: u32 = 1 << 10;
const IORING_OP_URING_CMD: u8 = 46;
const IORING_ENTER_GETEVENTS: u32 = 1 << 0;

const IORING_OFF_SQ_RING: i64 = 0;
const IORING_OFF_CQ_RING: i64 = 0x0800_0000;
const IORING_OFF_SQES: i64 = 0x1000_0000;

const PROT_READ: i32 = 0x1;
const PROT_WRITE: i32 = 0x2;
const MAP_SHARED: i32 = 0x01;
const MAP_POPULATE: i32 = 0x08000;

/// Encodes a Linux `_IOWR('u', nr, struct ublksrv_ctrl_cmd)` ioctl opcode for `UBLK_F_CMD_IOCTL_ENCODE`.
pub const fn ublk_ctrl_ioctl_op(cmd_nr: u32) -> u32 {
    let dir: u32 = 3; // _IOC_READ | _IOC_WRITE
    let ty: u32 = b'u' as u32;
    let size: u32 = 32; // size_of::<UblksrvCtrlCmd>()
    (dir << 30) | (size << 16) | (ty << 8) | (cmd_nr & 0xff)
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IoSqringOffsets {
    pub head: u32,
    pub tail: u32,
    pub ring_mask: u32,
    pub ring_entries: u32,
    pub flags: u32,
    pub dropped: u32,
    pub array: u32,
    pub resv1: u32,
    pub user_addr: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IoCqringOffsets {
    pub head: u32,
    pub tail: u32,
    pub ring_mask: u32,
    pub ring_entries: u32,
    pub overflow: u32,
    pub cqes: u32,
    pub flags: u32,
    pub resv1: u32,
    pub user_addr: u64,
}

/// Matches Linux `struct io_uring_params` (120 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IoUringParams {
    pub sq_entries: u32,
    pub cq_entries: u32,
    pub flags: u32,
    pub sq_thread_cpu: u32,
    pub sq_thread_idle: u32,
    pub features: u32,
    pub wq_fd: u32,
    pub resv: [u32; 3],
    pub sq_off: IoSqringOffsets,
    pub cq_off: IoCqringOffsets,
}

/// Matches Linux 128-byte SQE (`IORING_SETUP_SQE128`) carrying inline `UblksrvCtrlCmd` at offset 48.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct IoUringSqe128 {
    pub opcode: u8,
    pub flags: u8,
    pub ioprio: u16,
    pub fd: i32,
    pub cmd_op: u32,
    pub __pad1: u32,
    pub addr: u64,
    pub len: u32,
    pub op_flags: u32,
    pub user_data: u64,
    pub buf_index: u16,
    pub personality: u16,
    pub splice_fd_in: i32,
    pub cmd: [u8; 80],
}

impl Default for IoUringSqe128 {
    fn default() -> Self {
        Self {
            opcode: 0,
            flags: 0,
            ioprio: 0,
            fd: -1,
            cmd_op: 0,
            __pad1: 0,
            addr: 0,
            len: 0,
            op_flags: 0,
            user_data: 0,
            buf_index: 0,
            personality: 0,
            splice_fd_in: 0,
            cmd: [0u8; 80],
        }
    }
}

/// Matches Linux `struct io_uring_cqe` (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IoUringCqe {
    pub user_data: u64,
    pub res: i32,
    pub flags: u32,
}

unsafe extern "C" {
    fn syscall(num: i64, ...) -> i64;
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn close(fd: i32) -> i32;
}

/// Live `io_uring` SQE128 control client talking directly to `/dev/ublk-control`.
pub struct UblkControlClient {
    ring_fd: i32,
    ctrl_file: std::fs::File,
    sq_ring: *mut u8,
    sq_ring_len: usize,
    cq_ring: *mut u8,
    cq_ring_len: usize,
    sqes: *mut IoUringSqe128,
    sqes_len: usize,
    params: IoUringParams,
}

impl UblkControlClient {
    #[cfg(target_arch = "x86_64")]
    pub fn open() -> io::Result<Self> {
        let ctrl_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/ublk-control")?;

        let mut params = IoUringParams {
            flags: IORING_SETUP_SQE128,
            ..Default::default()
        };

        let ring_fd = unsafe {
            syscall(
                SYS_IO_URING_SETUP,
                8u32 as i64,
                (&mut params as *mut IoUringParams) as i64,
            )
        };
        if ring_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let ring_fd = ring_fd as i32;

        let sq_ring_len = (params.sq_off.array as usize) + (params.sq_entries as usize) * 4;
        let cq_ring_len = (params.cq_off.cqes as usize)
            + (params.cq_entries as usize) * std::mem::size_of::<IoUringCqe>();
        let sqes_len = (params.sq_entries as usize) * std::mem::size_of::<IoUringSqe128>();

        let sq_ring = unsafe {
            mmap(
                ptr::null_mut(),
                sq_ring_len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED | MAP_POPULATE,
                ring_fd,
                IORING_OFF_SQ_RING,
            )
        };
        if sq_ring as isize == -1 {
            unsafe { close(ring_fd) };
            return Err(io::Error::last_os_error());
        }

        let cq_ring = unsafe {
            mmap(
                ptr::null_mut(),
                cq_ring_len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED | MAP_POPULATE,
                ring_fd,
                IORING_OFF_CQ_RING,
            )
        };
        if cq_ring as isize == -1 {
            unsafe {
                munmap(sq_ring, sq_ring_len);
                close(ring_fd);
            }
            return Err(io::Error::last_os_error());
        }

        let sqes = unsafe {
            mmap(
                ptr::null_mut(),
                sqes_len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED | MAP_POPULATE,
                ring_fd,
                IORING_OFF_SQES,
            )
        } as *mut IoUringSqe128;
        if sqes as isize == -1 {
            unsafe {
                munmap(cq_ring, cq_ring_len);
                munmap(sq_ring, sq_ring_len);
                close(ring_fd);
            }
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            ring_fd,
            ctrl_file,
            sq_ring,
            sq_ring_len,
            cq_ring,
            cq_ring_len,
            sqes,
            sqes_len,
            params,
        })
    }

    /// Submits a single `IORING_OP_URING_CMD` control command to `/dev/ublk-control` and awaits its CQE.
    #[cfg(target_arch = "x86_64")]
    pub fn submit_ctrl_cmd(&self, cmd_nr: u32, payload: &UblksrvCtrlCmd) -> io::Result<i32> {
        unsafe {
            let sq_tail =
                &*(self.sq_ring.add(self.params.sq_off.tail as usize) as *const AtomicU32);
            let sq_mask = *(self.sq_ring.add(self.params.sq_off.ring_mask as usize) as *const u32);
            let sq_array = self.sq_ring.add(self.params.sq_off.array as usize) as *mut u32;

            let tail = sq_tail.load(Ordering::Relaxed);
            let idx = tail & sq_mask;

            let mut sqe = IoUringSqe128 {
                opcode: IORING_OP_URING_CMD,
                fd: self.ctrl_file.as_raw_fd(),
                cmd_op: ublk_ctrl_ioctl_op(cmd_nr),
                user_data: u64::from(cmd_nr),
                ..Default::default()
            };
            ptr::copy_nonoverlapping(
                (payload as *const UblksrvCtrlCmd) as *const u8,
                sqe.cmd.as_mut_ptr(),
                std::mem::size_of::<UblksrvCtrlCmd>(),
            );

            ptr::write(self.sqes.add(idx as usize), sqe);
            ptr::write(sq_array.add(idx as usize), idx);
            sq_tail.store(tail.wrapping_add(1), Ordering::Release);

            let ret = syscall(
                SYS_IO_URING_ENTER,
                i64::from(self.ring_fd),
                1i64,
                1i64,
                i64::from(IORING_ENTER_GETEVENTS),
                0i64,
                0i64,
            );
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }

            let cq_head =
                &*(self.cq_ring.add(self.params.cq_off.head as usize) as *const AtomicU32);
            let cq_mask = *(self.cq_ring.add(self.params.cq_off.ring_mask as usize) as *const u32);
            let cqes = self.cq_ring.add(self.params.cq_off.cqes as usize) as *const IoUringCqe;

            let head = cq_head.load(Ordering::Acquire);
            let cqe = ptr::read(cqes.add((head & cq_mask) as usize));
            cq_head.store(head.wrapping_add(1), Ordering::Release);
            Ok(cqe.res)
        }
    }

    /// Sends `UBLK_CMD_ADD_DEV` to allocate a live kernel `/dev/ublkb<id>` device node.
    #[cfg(target_arch = "x86_64")]
    pub fn add_device(&self, dev_info: &mut UblksrvCtrlDevInfo) -> io::Result<i32> {
        let cmd = UblksrvCtrlCmd {
            dev_id: dev_info.dev_id,
            queue_id: u16::MAX,
            len: std::mem::size_of::<UblksrvCtrlDevInfo>() as u16,
            addr: (dev_info as *mut UblksrvCtrlDevInfo) as u64,
            ..Default::default()
        };
        self.submit_ctrl_cmd(crate::uapi::UBLK_CMD_ADD_DEV, &cmd)
    }
}

impl Drop for UblkControlClient {
    fn drop(&mut self) {
        unsafe {
            munmap(self.sqes as *mut u8, self.sqes_len);
            munmap(self.cq_ring, self.cq_ring_len);
            munmap(self.sq_ring, self.sq_ring_len);
            close(self.ring_fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn io_uring_uapi_struct_sizes_match_linux_6_12_abi() {
        assert_eq!(size_of::<IoUringParams>(), 120);
        assert_eq!(size_of::<IoUringSqe128>(), 128);
        assert_eq!(size_of::<IoUringCqe>(), 16);
        assert_eq!(ublk_ctrl_ioctl_op(0x04), 0xc020_7504);
    }
}
