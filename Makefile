CROSS_COMPILE ?= arm-none-eabi-
HOSTCC ?= cc

BOARD := mocha
OUT := out/$(BOARD)
LD_SCRIPT := src/board/$(BOARD)/layout.ld
CORE := src/boot/main.c src/boot/memory.c
SOURCES := $(CORE) src/board/$(BOARD)/board.c
OBJECTS := $(addprefix $(OUT)/,$(SOURCES:.c=.o)) $(OUT)/src/arch/arm32/entry.o

WARN := -Wall -Wextra -Werror
ARCH := -march=armv7-a -marm -mfloat-abi=soft
CFLAGS := $(ARCH) $(WARN) -Os -std=c11 -ffreestanding -fpie -fno-stack-protector \
          -fno-unwind-tables -fno-asynchronous-unwind-tables

.PHONY: all host-test
all: $(OUT)/k0.bin

$(OUT)/k0.bin: $(OUT)/k0.elf
	$(CROSS_COMPILE)objcopy -O binary $< $@

$(OUT)/k0.elf: $(OBJECTS) $(LD_SCRIPT)
	$(CROSS_COMPILE)ld -T $(LD_SCRIPT) -Map=$(OUT)/k0.map -o $@ $(OBJECTS)

$(OUT)/%.o: %.c
	@mkdir -p $(@D)
	$(CROSS_COMPILE)gcc $(CFLAGS) -Isrc -MMD -MP -c $< -o $@

$(OUT)/%.o: %.S
	@mkdir -p $(@D)
	$(CROSS_COMPILE)gcc $(ARCH) -c $< -o $@

-include $(OBJECTS:.o=.d)

host-test:
	@mkdir -p out/host
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/unit/memory_test.c src/boot/memory.c -o out/host/memory_test
	$(HOSTCC) $(WARN) -std=c11 -Isrc tests/integration/boot_test.c $(CORE) -o out/host/boot_test
	out/host/memory_test
	out/host/boot_test
