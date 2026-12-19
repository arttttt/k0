BOARD ?= $(notdir $(patsubst %/board.mk,%,$(wildcard src/board/*/board.mk)))
OBJCOPY ?= llvm-objcopy
CARGO ?= cargo
export ZIMAGE

# Prefer an isolated toolchain when installed in this checkout.
ifneq ($(wildcard out/cargo-home/bin/rustup),)
export CARGO_HOME := $(CURDIR)/out/cargo-home
export RUSTUP_HOME := $(CURDIR)/out/rustup
export PATH := $(CARGO_HOME)/bin:$(PATH)
endif

.PHONY: all host-test
ifneq ($(MAKECMDGOALS),host-test)
ifneq ($(words $(BOARD)),1)
$(error Select a board with BOARD=<name>)
endif
include src/board/$(BOARD)/board.mk
include src/arch/$(ARCH)/arch.mk

OUT := out/$(BOARD)
CARGO_TARGET_DIR := $(CURDIR)/out/cargo
export CARGO_TARGET_DIR

all:
	@mkdir -p $(OUT)
	$(CARGO) rustc --locked --release --target $(TARGET) --features $(BOARD) --bin k0 -- \
		-C link-arg=-Map=$(abspath $(OUT))/k0.map
	cp $(CARGO_TARGET_DIR)/$(TARGET)/release/k0 $(OUT)/k0.elf
	$(OBJCOPY) -O binary $(OUT)/k0.elf $(OUT)/k0.bin
endif

host-test:
	$(CARGO) test --locked --lib
