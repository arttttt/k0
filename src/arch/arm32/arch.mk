TARGET := arm-none-eabi
CROSS_COMPILE ?= $(TARGET)-
ARCH_FLAGS := $(CPU_FLAGS) -marm -mfloat-abi=soft
ARCH_SOURCES := src/runtime/clear.c
