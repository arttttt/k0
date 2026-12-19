BOARD ?= $(notdir $(patsubst %/board.mk,%,$(wildcard src/board/*/board.mk)))
MODULES ?= storage display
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
RELEASE := $(CARGO_TARGET_DIR)/$(TARGET)/release

all:
	@mkdir -p $(OUT)
	$(CARGO) rustc --locked --release --target $(TARGET) --no-default-features --features "$(BOARD) $(MODULES)" --bin k0 -- \
		-C link-arg=-Map=$(RELEASE)/k0.map
	cp $(RELEASE)/k0 $(OUT)/k0.elf
	cp $(RELEASE)/k0.map $(OUT)/k0.map
	$(OBJCOPY) -O binary $(OUT)/k0.elf $(OUT)/k0.bin
endif

host-test:
	$(CARGO) test --locked --lib
