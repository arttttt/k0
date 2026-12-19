ARCH := arm32
CPU_FLAGS := -march=armv7-a
BOARD_SOURCES := $(BOARD_DIR)/probe.c
BOARD_SOURCES += src/drivers/mmc/emmc.c src/drivers/mmc/tegra.c
BOARD_SOURCES += src/drivers/display/tegra.c
