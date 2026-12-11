// SPDX-License-Identifier: GPL-3.0-only
//! Modular Ring 3 block storage backends for `achrust-ublk`.
//!
//! Moving storage transformations (file backing, integrity checksums, zero-fill)
//! into memory-safe Rust in Ring 3 eliminates Ring 0 storage driver memory bugs.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::uapi::SECTOR_SIZE;

/// 4 KiB integrity verification block size.
pub const INTEGRITY_BLOCK_SIZE: usize = 4096;

/// Live I/O telemetry counters for a Ring 3 block backend.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendStats {
    pub read_ops: u64,
    pub write_ops: u64,
    pub flush_ops: u64,
    pub discard_ops: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub integrity_mismatches: u64,
}

/// Storage backend trait serviced by `UblkQueueEngine`.
pub trait BlockBackend: Send + Sync {
    fn capacity_bytes(&self) -> u64;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()>;
    fn flush(&self) -> io::Result<()>;
    fn discard(&self, offset: u64, len: usize) -> io::Result<()>;
    fn stats(&self) -> BackendStats;
}

/// Fast in-memory Ring 3 RAM block device (ideal for ephemeral scratch & CI testing).
pub struct MemoryBackend {
    data: RwLock<Vec<u8>>,
    stats: RwLock<BackendStats>,
}

impl MemoryBackend {
    pub fn new(size_bytes: usize) -> io::Result<Self> {
        if size_bytes == 0 || !size_bytes.is_multiple_of(SECTOR_SIZE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "size must be a positive multiple of 512 bytes",
            ));
        }
        Ok(Self {
            data: RwLock::new(vec![0u8; size_bytes]),
            stats: RwLock::new(BackendStats::default()),
        })
    }

    /// Corrupts a single byte directly (for unit tests verifying `IntegrityBackend` tamper detection).
    #[cfg(test)]
    pub fn inject_raw_bitflip(&self, offset: usize) {
        let mut guard = self.data.write().expect("memory lock poisoned");
        guard[offset] ^= 0xff;
    }
}

impl BlockBackend for MemoryBackend {
    fn capacity_bytes(&self) -> u64 {
        self.data.read().expect("memory lock poisoned").len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let start = offset as usize;
        let end = start
            .checked_add(buf.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
        let guard = self.data.read().expect("memory lock poisoned");
        if end > guard.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "read beyond block capacity",
            ));
        }
        buf.copy_from_slice(&guard[start..end]);
        let mut st = self.stats.write().expect("stats lock poisoned");
        st.read_ops += 1;
        st.bytes_read += buf.len() as u64;
        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()> {
        let start = offset as usize;
        let end = start
            .checked_add(buf.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
        let mut guard = self.data.write().expect("memory lock poisoned");
        if end > guard.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "write beyond block capacity",
            ));
        }
        guard[start..end].copy_from_slice(buf);
        let mut st = self.stats.write().expect("stats lock poisoned");
        st.write_ops += 1;
        st.bytes_written += buf.len() as u64;
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.stats.write().expect("stats lock poisoned").flush_ops += 1;
        Ok(())
    }

    fn discard(&self, offset: u64, len: usize) -> io::Result<()> {
        let start = offset as usize;
        let end = start
            .checked_add(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
        let mut guard = self.data.write().expect("memory lock poisoned");
        if end > guard.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "discard beyond block capacity",
            ));
        }
        guard[start..end].fill(0);
        self.stats.write().expect("stats lock poisoned").discard_ops += 1;
        Ok(())
    }

    fn stats(&self) -> BackendStats {
        self.stats.read().expect("stats lock poisoned").clone()
    }
}

/// Thread-safe positional file-backed Ring 3 block device (`pread`/`pwrite` via `FileExt`).
pub struct FileBackend {
    file: File,
    capacity: u64,
    stats: RwLock<BackendStats>,
}

impl FileBackend {
    pub fn open_or_create(path: &Path, size_bytes: u64) -> io::Result<Self> {
        if size_bytes == 0 || !size_bytes.is_multiple_of(SECTOR_SIZE as u64) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "size must be a positive multiple of 512 bytes",
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let current_len = file.metadata()?.len();
        if current_len < size_bytes {
            file.set_len(size_bytes)?;
        }
        let capacity = file.metadata()?.len();
        Ok(Self {
            file,
            capacity,
            stats: RwLock::new(BackendStats::default()),
        })
    }
}

impl BlockBackend for FileBackend {
    fn capacity_bytes(&self) -> u64 {
        self.capacity
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "read beyond backing file capacity",
            ));
        }
        self.file.read_exact_at(buf, offset)?;
        let mut st = self.stats.write().expect("stats lock poisoned");
        st.read_ops += 1;
        st.bytes_read += buf.len() as u64;
        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "write beyond backing file capacity",
            ));
        }
        self.file.write_all_at(buf, offset)?;
        let mut st = self.stats.write().expect("stats lock poisoned");
        st.write_ops += 1;
        st.bytes_written += buf.len() as u64;
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.file.sync_data()?;
        self.stats.write().expect("stats lock poisoned").flush_ops += 1;
        Ok(())
    }

    fn discard(&self, offset: u64, len: usize) -> io::Result<()> {
        if offset.saturating_add(len as u64) > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "discard beyond backing file capacity",
            ));
        }
        let zeros = vec![0u8; len.min(64 * 1024)];
        let mut remaining = len;
        let mut pos = offset;
        while remaining > 0 {
            let chunk = remaining.min(zeros.len());
            self.file.write_all_at(&zeros[..chunk], pos)?;
            pos += chunk as u64;
            remaining -= chunk;
        }
        self.stats.write().expect("stats lock poisoned").discard_ops += 1;
        Ok(())
    }

    fn stats(&self) -> BackendStats {
        self.stats.read().expect("stats lock poisoned").clone()
    }
}

/// Integrity-checked Ring 3 block wrapper maintaining per-4KiB block FNV-1a tags.
///
/// Detects silent bitrot or backing-store tampering completely inside Ring 3 and
/// surfaces a clean `-EIO` error without risking a Ring 0 kernel panic.
pub struct IntegrityBackend<B: BlockBackend> {
    inner: B,
    tags: RwLock<Vec<u64>>,
    mismatches: RwLock<u64>,
}

impl<B: BlockBackend> IntegrityBackend<B> {
    pub fn new(inner: B) -> io::Result<Self> {
        let cap = inner.capacity_bytes();
        if cap == 0 || !cap.is_multiple_of(INTEGRITY_BLOCK_SIZE as u64) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "integrity backend requires capacity multiple of 4096 bytes",
            ));
        }
        let blocks = (cap / INTEGRITY_BLOCK_SIZE as u64) as usize;
        let zero_tag = block_checksum(&[0u8; INTEGRITY_BLOCK_SIZE]);
        Ok(Self {
            inner,
            tags: RwLock::new(vec![zero_tag; blocks]),
            mismatches: RwLock::new(0),
        })
    }

    #[cfg(test)]
    pub fn inner(&self) -> &B {
        &self.inner
    }
}

impl<B: BlockBackend> BlockBackend for IntegrityBackend<B> {
    fn capacity_bytes(&self) -> u64 {
        self.inner.capacity_bytes()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let first_block = (offset / INTEGRITY_BLOCK_SIZE as u64) as usize;
        let end_byte = offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
        if end_byte > self.capacity_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "read beyond capacity",
            ));
        }
        let last_block = ((end_byte.saturating_sub(1)) / INTEGRITY_BLOCK_SIZE as u64) as usize;

        let tags = self.tags.read().expect("tags lock poisoned");
        let mut block_buf = [0u8; INTEGRITY_BLOCK_SIZE];
        for blk in first_block..=last_block {
            let blk_off = (blk as u64) * (INTEGRITY_BLOCK_SIZE as u64);
            self.inner.read_at(blk_off, &mut block_buf)?;
            let actual = block_checksum(&block_buf);
            if actual != tags[blk] {
                *self.mismatches.write().expect("mismatch lock poisoned") += 1;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Ring 3 block integrity failure on 4KiB block #{blk}: expected {:#018x}, got {:#018x}",
                        tags[blk], actual
                    ),
                ));
            }

            let copy_start = offset.max(blk_off) - blk_off;
            let copy_end = end_byte.min(blk_off + INTEGRITY_BLOCK_SIZE as u64) - blk_off;
            let dst_start = (offset.max(blk_off) - offset) as usize;
            let dst_len = (copy_end - copy_start) as usize;
            buf[dst_start..dst_start + dst_len]
                .copy_from_slice(&block_buf[copy_start as usize..copy_end as usize]);
        }
        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()> {
        let end_byte = offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
        if end_byte > self.capacity_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "write beyond capacity",
            ));
        }
        let first_block = (offset / INTEGRITY_BLOCK_SIZE as u64) as usize;
        let last_block = ((end_byte.saturating_sub(1)) / INTEGRITY_BLOCK_SIZE as u64) as usize;

        let mut tags = self.tags.write().expect("tags lock poisoned");
        let mut block_buf = [0u8; INTEGRITY_BLOCK_SIZE];

        for blk in first_block..=last_block {
            let blk_off = (blk as u64) * (INTEGRITY_BLOCK_SIZE as u64);
            let copy_start = offset.max(blk_off) - blk_off;
            let copy_end = end_byte.min(blk_off + INTEGRITY_BLOCK_SIZE as u64) - blk_off;
            let src_start = (offset.max(blk_off) - offset) as usize;
            let src_len = (copy_end - copy_start) as usize;

            if src_len < INTEGRITY_BLOCK_SIZE {
                self.inner.read_at(blk_off, &mut block_buf)?;
            }
            block_buf[copy_start as usize..copy_end as usize]
                .copy_from_slice(&buf[src_start..src_start + src_len]);
            self.inner.write_at(blk_off, &block_buf)?;
            tags[blk] = block_checksum(&block_buf);
        }
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.inner.flush()
    }

    fn discard(&self, offset: u64, len: usize) -> io::Result<()> {
        let zeros = vec![0u8; len];
        self.write_at(offset, &zeros)
    }

    fn stats(&self) -> BackendStats {
        let mut st = self.inner.stats();
        st.integrity_mismatches = *self.mismatches.read().expect("mismatch lock poisoned");
        st
    }
}

fn block_checksum(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrity_backend_detects_silent_corruption() {
        let mem = MemoryBackend::new(64 * 1024).unwrap();
        let integrity = IntegrityBackend::new(mem).unwrap();

        let payload = vec![0x5Au8; 4096];
        integrity.write_at(4096, &payload).unwrap();

        let mut out = vec![0u8; 4096];
        integrity.read_at(4096, &mut out).unwrap();
        assert_eq!(out, payload);

        // Simulate silent media bitflip in underlying storage
        integrity.inner().inject_raw_bitflip(4096 + 17);
        let err = integrity.read_at(4096, &mut out).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(integrity.stats().integrity_mismatches, 1);
    }
}
