BOARD ?= $(notdir $(patsubst %/board.mk,%,$(wildcard src/board/*/board.mk)))
MODULES ?= storage display
ifneq ($(filter-out storage display logo panel ext4 zip android fast-emmc stage verify handoff split,$(MODULES)),)
$(error Unknown module in MODULES=$(MODULES))
endif
FEATURES := $(sort $(MODULES))
OBJCOPY ?= llvm-objcopy
CARGO ?= cargo
export ZIMAGE
ifneq ($(filter logo,$(FEATURES)),)
# Changing HEAD must also invalidate Cargo's cached build script output.
export K0_LOGO_REVISION := $(shell test -e .git && git rev-parse --verify HEAD 2>/dev/null)
endif

# Prefer an isolated toolchain when installed in this checkout.
ifneq ($(wildcard out/cargo-home/bin/rustup),)
export CARGO_HOME := $(CURDIR)/out/cargo-home
export RUSTUP_HOME := $(CURDIR)/out/rustup
export PATH := $(CARGO_HOME)/bin:$(PATH)
endif

.PHONY: all host-test lint
ifneq ($(MAKECMDGOALS),host-test)
ifneq ($(words $(BOARD)),1)
$(error Select a board with BOARD=<name>)
endif
include src/board/$(BOARD)/board.mk
include src/hardware/arch/$(ARCH)/arch.mk

OUT := out/$(BOARD)
CARGO_TARGET_DIR := $(CURDIR)/out/cargo
export CARGO_TARGET_DIR
RELEASE := $(CARGO_TARGET_DIR)/$(TARGET)/release
empty :=
space := $(empty) $(empty)
# Cargo can reuse different feature sets without invoking the linker again.
MAP := $(RELEASE)/k0-$(subst $(space),-,$(strip $(BOARD) $(FEATURES))).map

all:
	@mkdir -p $(OUT)
	$(CARGO) rustc --message-format=json-render-diagnostics --locked --release --target $(TARGET) --no-default-features --features "$(BOARD) $(FEATURES)" --bin k0 -- \
		-C link-arg=-Map=$(MAP) > $(OUT)/cargo.jsonl
	cp $(RELEASE)/k0 $(OUT)/k0.elf
	cp $(MAP) $(OUT)/k0.map
	$(OBJCOPY) -O binary $(OUT)/k0.elf $(OUT)/k0.bin
	python3 tools/build_info.py $(OUT)
endif

host-test:
	$(CARGO) test --locked --lib --tests --no-default-features --features "$(FEATURES)"

ifneq ($(filter panel,$(FEATURES)),)
ifeq ($(shell uname -s),Linux)
	RUSTFLAGS="$(RUSTFLAGS) -Crelocation-model=static" $(CARGO) test --locked --no-default-features --features panel --test mocha_panel backlight::retry_light_then_stop_head_links_and_panel -- --ignored --exact
endif
endif

lint:
	@! grep -nE '^Warning: truncated output|…[[:digit:]]+ tokens truncated…' README.md docs/*.md tools/mocha/README.md
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --locked --lib --tests --no-default-features --features "$(FEATURES)" -- -D warnings
	$(CARGO) clippy --locked --release --target $(TARGET) --no-default-features --features "$(BOARD) $(FEATURES)" --bin k0 -- -D warnings
