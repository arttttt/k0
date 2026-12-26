# Select a board in a separate invocation, before evaluating build rules.
ifneq ($(filter %_defconfig,$(MAKECMDGOALS)),)
ifneq ($(words $(MAKECMDGOALS)),1)
$(error Run make <board>_defconfig separately)
endif
PRESETS := $(notdir $(wildcard configs/*_defconfig))
.PHONY: $(PRESETS)
$(PRESETS): %: configs/%
	@mkdir -p out
	@cp "$<" out/.config.tmp && mv out/.config.tmp out/.config
	@echo "Selected $< in out/.config"
else
ifneq ($(wildcard out/.config),)
include out/.config
ifneq ($(words $(CONFIG_BOARD)),1)
$(error Invalid out/.config. Reselect a board with make <board>_defconfig)
endif
BOARD ?= $(CONFIG_BOARD)
ifneq ($(BOARD),$(CONFIG_BOARD))
$(error BOARD conflicts with out/.config. Reselect a board with make <board>_defconfig)
endif
MODULES ?= $(CONFIG_MODULES)
endif

BOARD ?= $(notdir $(patsubst %/board.mk,%,$(wildcard src/board/*/board.mk)))
ifeq ($(MAKECMDGOALS),integration)
ifneq ($(strip $(ZIMAGE)),)
$(error The integration package contains k0 alone. Unset ZIMAGE)
endif
MODULES ?=
else
MODULES ?= storage display
endif
ifneq ($(filter-out storage display logo panel ext4 zip android fast-emmc sd stage verify handoff split icache dcache trial-model app-profile ram-bench ram-info,$(MODULES)),)
$(error Unknown module in MODULES=$(MODULES))
endif
FEATURES := $(sort $(MODULES))
OBJCOPY ?= llvm-objcopy
LLVM_NM ?= llvm-nm
CARGO ?= cargo
export ZIMAGE
# Pin one UTC date for Cargo and the build record, even across midnight.
export K0_VERSION := $(or $(K0_VERSION),$(shell python3 -B tools/version.py))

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
ifeq ($(MAKECMDGOALS),integration)
OUT := $(OUT)/integration
.PHONY: integration
integration: all
	python3 -B tools/integration.py $(OUT) $(BOARD) $(TARGET) "$(LLVM_NM)" \
		$(PAYLOAD_BASE) $(INITRD_BASE) $(ZIMAGE_WORKSPACE)
endif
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
	python3 -B tools/build_info.py $(OUT)
endif

PYTHON ?= python3
host-test:
ifneq ($(filter trial-model,$(FEATURES)),)
	$(PYTHON) -B tests/k0try_vectors.py
endif
	$(PYTHON) -B -m unittest discover -s tests -p test_k0br.py
	$(PYTHON) -B -m unittest discover -s tests -p test_app_profile.py
ifneq ($(filter split trial-model app-profile ram-bench,$(FEATURES)),)
	$(PYTHON) -B -m unittest discover -s tests -p test_boot_plan.py
endif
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
endif
