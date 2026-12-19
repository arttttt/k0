HOSTCC ?= cc
BOARD ?= $(notdir $(patsubst %/board.mk,%,$(wildcard src/board/*/board.mk)))
CORE := src/boot/main.c src/boot/memory.c
LINUX := src/linux/fdt.c src/linux/zimage.c
WARN := -Wall -Wextra -Werror

.PHONY: all host-test
ifneq ($(MAKECMDGOALS),host-test)
ifneq ($(words $(BOARD)),1)
$(error Select a board with BOARD=<name>)
endif
BOARD_DIR := src/board/$(BOARD)
include $(BOARD_DIR)/board.mk
include src/arch/$(ARCH)/arch.mk

OUT := out/$(BOARD)
LD_SCRIPT := $(BOARD_DIR)/layout.ld
SOURCES := $(CORE) $(LINUX) $(BOARD_DIR)/board.c $(BOARD_SOURCES) $(ARCH_SOURCES)
OBJECTS := $(addprefix $(OUT)/,$(SOURCES:.c=.o)) $(OUT)/src/arch/$(ARCH)/entry.o $(OUT)/src/linux/payload.o

ifeq ($(LLVM),1)
CC := clang --target=$(TARGET)
LD := ld.lld
OBJCOPY := llvm-objcopy
else
CC := $(CROSS_COMPILE)gcc
LD := $(CROSS_COMPILE)ld
OBJCOPY := $(CROSS_COMPILE)objcopy
endif

CFLAGS := $(ARCH_FLAGS) $(WARN) -Os -std=c11 -ffreestanding -fpie -fno-stack-protector \
          -fno-unwind-tables -fno-asynchronous-unwind-tables

all: $(OUT)/k0.bin

$(OUT)/k0.bin: $(OUT)/k0.elf
	$(OBJCOPY) -O binary $< $@

$(OUT)/k0.elf: $(OBJECTS) $(LD_SCRIPT)
	$(LD) -T $(LD_SCRIPT) -Map=$(OUT)/k0.map -o $@ $(OBJECTS)

$(OBJECTS): $(MAKEFILE_LIST)
$(OUT)/%.o: %.c
	@mkdir -p $(@D)
	$(CC) $(CFLAGS) -Isrc -MMD -MP -c $< -o $@

# The payload path can change between invocations, even to an older file.
.PHONY: FORCE
$(OUT)/src/linux/payload.o: src/linux/payload.S FORCE
	@mkdir -p $(@D)
	$(CC) $(ARCH_FLAGS) $(if $(ZIMAGE),-DK0_ZIMAGE='"$(abspath $(ZIMAGE))"') -c $< -o $@

$(OUT)/%.o: %.S
	@mkdir -p $(@D)
	$(CC) $(ARCH_FLAGS) -c $< -o $@

-include $(OBJECTS:.o=.d)
endif

host-test:
	@mkdir -p out/host
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/unit/memory_test.c src/boot/memory.c -o out/host/memory_test
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/integration/boot_test.c $(CORE) -o out/host/boot_test
	out/host/memory_test
	out/host/boot_test
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/unit/image_test.c $(LINUX) -o out/host/image_test
	out/host/image_test
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/unit/emmc_test.c src/drivers/mmc/emmc.c -o out/host/emmc_test
	out/host/emmc_test
