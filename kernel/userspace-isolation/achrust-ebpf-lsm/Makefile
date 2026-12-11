TARGET ?= bpfel-unknown-none
OUT_BIN := target/$(TARGET)/release/achrust-ebpf-lsm

.PHONY: build inspect clean

build:
	cargo +nightly build --release --target=$(TARGET) -Z build-std=core

inspect: build
	llvm-objdump -h $(OUT_BIN)
	llvm-objdump --syms $(OUT_BIN) | grep -E "lsm|POLICY_CONFIG|PROTECTED_PREFIXES|AUDIT_EVENTS" || true

clean:
	cargo clean
