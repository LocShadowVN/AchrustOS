// SPDX-License-Identifier: GPL-3.0-only
//! `achrust-ublk`: Crash-isolated Ring 3 Rust userspace block driver for AchrustOS.

mod backend;
mod driver;
mod uapi;
mod uring;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use backend::{BlockBackend, FileBackend, IntegrityBackend, MemoryBackend};
use clap::{Parser, Subcommand};
use driver::{UblkDeviceConfig, UblkKernelProbe, UblkQueueEngine};
use uapi::{UBLK_IO_OP_FLUSH, UBLK_IO_OP_READ, UBLK_IO_OP_WRITE, UblksrvIoDesc};

#[derive(Debug, Parser)]
#[command(
    name = "achrust-ublk",
    about = "AchrustOS Ring 3 Crash-Isolated Rust Userspace Block Driver (Linux ublk)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Inspect host `/dev/ublk-control` & `ublk_drv` kernel ABI readiness.
    Probe,
    /// Run a self-contained Ring 3 ublk queue benchmark (memory or file backend + optional integrity).
    Bench {
        #[arg(long, default_value_t = 16)]
        size_mib: u64,
        #[arg(long, default_value_t = 256)]
        ops: u64,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        verify_integrity: bool,
    },
    /// Plan or initialize a Ring 3 ublk block device (`mem` or `file` backend).
    Serve {
        #[arg(long, default_value = "mem")]
        backend: String,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, default_value_t = 64)]
        size_mib: u64,
        #[arg(long, default_value_t = false)]
        readonly: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        verify_integrity: bool,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Commands::Probe) {
        Commands::Probe => {
            let probe = UblkKernelProbe::probe();
            println!("=== achrust-ublk (Ring 3 Crash-Isolated Block Subsystem) ===");
            println!(
                "  /dev/ublk-control device : {}",
                yes_no(probe.control_dev_exists)
            );
            println!(
                "  ublk_drv kernel module   : {}",
                yes_no(probe.module_loaded)
            );
            println!(
                "  io_uring kernel support  : {}",
                yes_no(probe.io_uring_supported)
            );
            println!(
                "  Live Ring 3 attach ready : {}",
                yes_no(probe.ready_for_live_attach)
            );
        }
        Commands::Bench {
            size_mib,
            ops,
            verify_integrity,
        } => {
            let bytes = (size_mib * 1024 * 1024) as usize;
            let backend: Arc<dyn BlockBackend> = if verify_integrity {
                Arc::new(IntegrityBackend::new(MemoryBackend::new(bytes)?)?)
            } else {
                Arc::new(MemoryBackend::new(bytes)?)
            };
            let engine = UblkQueueEngine::new(UblkDeviceConfig::default(), backend);
            let mut io_buf = vec![0x42u8; 4096];
            let max_blocks = (bytes / 4096).max(1) as u64;

            let start = Instant::now();
            for i in 0..ops {
                let sector = (i % max_blocks) * 8;
                let w = UblksrvIoDesc {
                    op_flags: u32::from(UBLK_IO_OP_WRITE),
                    nr_sectors: 8,
                    start_sector: sector,
                    addr: 0,
                };
                let wr = engine.handle_io_desc(&w, &mut io_buf);
                if wr != 4096 {
                    bail!("write failed with errno {wr}");
                }
                let r = UblksrvIoDesc {
                    op_flags: u32::from(UBLK_IO_OP_READ),
                    nr_sectors: 8,
                    start_sector: sector,
                    addr: 0,
                };
                let rr = engine.handle_io_desc(&r, &mut io_buf);
                if rr != 4096 {
                    bail!("read failed with errno {rr}");
                }
            }
            let flush = UblksrvIoDesc {
                op_flags: u32::from(UBLK_IO_OP_FLUSH),
                ..Default::default()
            };
            engine.handle_io_desc(&flush, &mut io_buf);

            let elapsed = start.elapsed();
            let stats = engine.stats();
            println!("=== achrust-ublk Ring 3 Queue Benchmark (integrity={verify_integrity}) ===");
            println!("  Capacity    : {size_mib} MiB");
            println!("  Ops (R+W)   : {} ({:.2?})", ops * 2, elapsed);
            println!(
                "  Read/Write  : {} bytes read, {} bytes written",
                stats.bytes_read, stats.bytes_written
            );
            println!("  Mismatches  : {}", stats.integrity_mismatches);
        }
        Commands::Serve {
            backend,
            file,
            size_mib,
            readonly,
            verify_integrity,
            dry_run,
        } => {
            let size_bytes = size_mib * 1024 * 1024;
            let store: Arc<dyn BlockBackend> = match backend.as_str() {
                "mem" => {
                    let mem = MemoryBackend::new(size_bytes as usize)?;
                    if verify_integrity {
                        Arc::new(IntegrityBackend::new(mem)?)
                    } else {
                        Arc::new(mem)
                    }
                }
                "file" => {
                    let path = file.ok_or_else(|| {
                        anyhow::anyhow!("--file <PATH> is required for --backend file")
                    })?;
                    let fb = FileBackend::open_or_create(&path, size_bytes)?;
                    if verify_integrity {
                        Arc::new(IntegrityBackend::new(fb)?)
                    } else {
                        Arc::new(fb)
                    }
                }
                other => bail!("unsupported backend `{other}`; expected `mem` or `file`"),
            };

            let cfg = UblkDeviceConfig {
                readonly,
                ..Default::default()
            };
            let engine = UblkQueueEngine::new(cfg, store);
            let info = engine.build_ctrl_dev_info(std::process::id() as i32);
            let params = engine.build_basic_params();

            println!(
                "[achrust-ublk] UBLK_CMD_ADD_DEV: queues={}, depth={}, sectors={}, flags={:#x}",
                info.nr_hw_queues, info.queue_depth, params.dev_sectors, info.flags
            );

            if dry_run {
                println!(
                    "[achrust-ublk] dry-run mode active; validated UAPI control/params payloads without attaching /dev/ublk-control."
                );
                return Ok(());
            }

            let probe = UblkKernelProbe::probe();
            if !probe.ready_for_live_attach {
                bail!(
                    "/dev/ublk-control missing. Boot into `linux-achrust` or run `modprobe ublk_drv`."
                );
            }
            let client = uring::UblkControlClient::open()?;
            let mut dev_info = info;
            let res = client.add_device(&mut dev_info)?;
            if res < 0 {
                bail!("UBLK_CMD_ADD_DEV returned kernel errno {res} (ensure CAP_SYS_ADMIN / root)");
            }
            println!(
                "[achrust-ublk] LIVE kernel control plane attached: allocated /dev/ublkb{} (queues={}, sectors={})",
                dev_info.dev_id, dev_info.nr_hw_queues, params.dev_sectors
            );
        }
    }

    Ok(())
}

fn yes_no(v: bool) -> &'static str {
    if v { "READY" } else { "MISSING" }
}
