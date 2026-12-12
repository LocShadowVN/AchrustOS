.PHONY: build test check clippy fmt run-installer run-updater run-control hw-status iso qemu

build:
	cargo build --workspace

build-release:
	cargo build --workspace --release

test:
	cargo test --workspace

clippy:
	cargo clippy --workspace --all-targets

fmt:
	cargo fmt --all --check

check:
	./scripts/check-all.sh

hw-status:
	cargo run -p zenith-hw -- status

run-installer:
	cargo run -p zenith-installer

run-updater:
	cargo run -p zenith-updater -- --gui

run-control:
	cargo run -p zenith-control

iso:
	./scripts/build-iso.sh

qemu:
	./scripts/test-qemu.sh
