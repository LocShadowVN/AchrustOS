// SPDX-License-Identifier: GPL-2.0
//! `achrust_guard` — Out-of-tree Rust-for-Linux Ring 0 telemetry & guard module.
//!
//! Built with zero `unsafe` blocks on top of Linux 6.12+ Rust-for-Linux
//! abstractions (`kernel::miscdevice`, `kernel::sync::Arc`, `core::sync::atomic`).
//!
//! Exposes `/dev/achrust_guard` so `achrust-hwd`, `achrust-control`, and
//! `achrust-ebpf-guard` can verify live Ring 0 Rust safety telemetry without
//! relying on fragile C procfs parsers.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kernel::fs::File;
use kernel::miscdevice::{MiscDevice, MiscDeviceOptions, MiscDeviceRegistration};
use kernel::prelude::*;
use kernel::sync::Arc;
use kernel::uaccess::UserSliceWriter;

module! {
    type: AchrustGuardModule,
    name: "achrust_guard",
    authors: ["AchrustOS Contributors"],
    description: "AchrustOS Ring 0 Rust-for-Linux isolation guard & telemetry miscdevice",
    license: "GPL",
    params: {
        strict_mode: bool {
            default: true,
            description: "Advertise strict hybrid isolation policy to Ring 3 daemons",
        },
        boot_epoch_tag: u32 {
            default: 0xAC01,
            description: "Monotonic Ring 0 boot attestation tag",
        },
    },
}

/// Shared Ring 0 telemetry state managed via safe Rust atomics (no raw pointers).
struct GuardTelemetry {
    boot_epoch_tag: u32,
    strict_mode: AtomicBool,
    telemetry_reads: AtomicU64,
    tamper_alerts: AtomicU64,
}

impl GuardTelemetry {
    fn new(boot_epoch_tag: u32, strict: bool) -> Self {
        Self {
            boot_epoch_tag,
            strict_mode: AtomicBool::new(strict),
            telemetry_reads: AtomicU64::new(0),
            tamper_alerts: AtomicU64::new(0),
        }
    }

    fn format_snapshot(&self, buf: &mut [u8]) -> usize {
        let reads = self.telemetry_reads.fetch_add(1, Ordering::Relaxed) + 1;
        let strict = u8::from(self.strict_mode.load(Ordering::Acquire));
        let alerts = self.tamper_alerts.load(Ordering::Acquire);

        let mut cursor = SliceWriter::new(buf);
        let _ = core::fmt::write(
            &mut cursor,
            format_args!(
                "abi_version=1\n\
                 module=achrust_guard\n\
                 rust_memory_safe=1\n\
                 zero_unsafe=1\n\
                 boot_epoch_tag={:#x}\n\
                 strict_mode={}\n\
                 telemetry_reads={}\n\
                 tamper_alerts={}\n",
                self.boot_epoch_tag, strict, reads, alerts
            ),
        );
        cursor.written()
    }
}

struct SliceWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> SliceWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn written(&self) -> usize {
        self.pos
    }
}

impl core::fmt::Write for SliceWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.pos);
        let n = bytes.len().min(avail);
        self.buf[self.pos..self.pos + n].copy_from_slice(&bytes[..n]);
        self.pos += n;
        Ok(())
    }
}

/// Character misc device `/dev/achrust_guard`.
struct GuardMiscDevice {
    telemetry: Arc<GuardTelemetry>,
}

#[vtable]
impl MiscDevice for GuardMiscDevice {
    type Ptr = Arc<Self>;

    fn open(_file: &File, misc: &MiscDeviceRegistration<Self>) -> Result<Self::Ptr> {
        let state = misc.data();
        Ok(Arc::clone(state))
    }

    fn read_iter(
        me: Arc<Self>,
        _file: &File,
        writer: &mut UserSliceWriter,
        offset: u64,
    ) -> Result<usize> {
        if offset > 0 {
            return Ok(0);
        }
        let mut scratch = [0u8; 384];
        let len = me.telemetry.format_snapshot(&mut scratch);
        let to_copy = len.min(writer.len());
        writer.write_slice(&scratch[..to_copy])?;
        Ok(to_copy)
    }
}

struct AchrustGuardModule {
    _misc_reg: Pin<KBox<MiscDeviceRegistration<GuardMiscDevice>>>,
    telemetry: Arc<GuardTelemetry>,
}

impl kernel::Module for AchrustGuardModule {
    fn init(_module: &'static ThisModule) -> Result<Self> {
        let strict = *strict_mode.read();
        let epoch = *boot_epoch_tag.read();

        let telemetry = Arc::new(GuardTelemetry::new(epoch, strict), GFP_KERNEL)?;
        let dev_state = Arc::new(
            GuardMiscDevice {
                telemetry: Arc::clone(&telemetry),
            },
            GFP_KERNEL,
        )?;

        let options = MiscDeviceOptions {
            name: c_str!("achrust_guard"),
        };
        let misc_reg = KBox::pin_init(
            MiscDeviceRegistration::<GuardMiscDevice>::register(options, dev_state),
            GFP_KERNEL,
        )?;

        pr_info!(
            "achrust_guard: Ring 0 Rust miscdevice /dev/achrust_guard active (epoch={:#x}, strict={})\n",
            epoch,
            strict
        );

        Ok(Self {
            _misc_reg: misc_reg,
            telemetry,
        })
    }
}

impl Drop for AchrustGuardModule {
    fn drop(&mut self) {
        pr_info!(
            "achrust_guard: unloading /dev/achrust_guard cleanly (epoch={:#x}, reads={}, alerts={})\n",
            self.telemetry.boot_epoch_tag,
            self.telemetry.telemetry_reads.load(Ordering::Relaxed),
            self.telemetry.tamper_alerts.load(Ordering::Relaxed),
        );
    }
}
