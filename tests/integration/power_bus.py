"""Mocha power-bus model for ARM eMMC tests. No regulator writes are legal."""
import struct

# CAR, fuse shadow, CL_DVFS and I2C5 (K1 TRM chapters 5, 6 and 33).
RESET_H, ENABLE_H, ENABLE_W = 0x08, 0x14, 0x364
ASSERT, RELEASE, OPEN, CLOSE = 0x308, 0x30c, 0x328, 0x32c
DVCO_RESET, SOURCE = 0x2f4, 0x128
FUSE, I2C5, DVFS = 1 << 7, 1 << 15, 1 << 27
SKU_PAGE, SKU_INFO, MOCHA = 0x7000f000, 0x910, 0x27
DFLL, MASTER = 0x70110000, 0x7000d000
FREQ, OUTPUT, ARBITRATION, PENDING, DFLL_DIV = 0x14, 0x20, 0x40, 0x48, 0x16c
DFLL_RESET = {FREQ: 0xff40, OUTPUT: 0x50200000, ARBITRATION: 0x10f000, DFLL_DIV: 0x190001}
STATUS, NORMAL_BUSY, NORMAL_MODE = 0x1c, 1 << 8, 1 << 11
PACKET_STATUS, STALE_BUSY = 0x58, 0x10001
CONFIG, SLAVE, TX, RX, FIFO, COUNTS = 0, 0x20, 0x50, 0x54, 0x5c, 0x60
IRQ, DIVISOR, CLEAR, LOAD = 0x68, 0x6c, 0x84, 0x8c
EMPTY, TX_REQUEST, DONE, NO_ACK = 0x800080, 2, 0xc0, 8
SL_DELAY, SL_MASK, ARBITRATION_LOST = 0x3c, 0x40, 4
TIMING = {0x94: 0x204, 0x98: 0x4070404, 0x9c: 0x308, 0xa0: 0xb0b0b}
INHERITED = {CONFIG: 0xc00, FIFO: 0xe0, DIVISOR: 59 << 16}
RESET = {CONFIG: 0x800, FIFO: 0, DIVISOR: 0x190001}
SMPS7_CTRL, SMPS7_VOLTAGE, AUTO = 0x30, 0x33, 0x11
HEADER, PMIC_WRITE_RESTART, PMIC_READ_STOP = 0x14010, 0x100b0, 0xa00b0


class PowerBus:
    def __init__(self, voltage, fault=None):
        self.voltage, self.fault = voltage, fault
        self.gated, self.reset, self.loaded = True, False, False
        self.events, self.tx, self.samples = [], [], []
        self.pending_checks = self.irq_reads = self.delay_reads = 0
        self.reg = {**INHERITED, **TIMING, SL_DELAY: 0x1e, SL_MASK: 0xfd, SLAVE: 4,
                    CLEAR: 0x90004, IRQ: TX_REQUEST, PACKET_STATUS: STALE_BUSY,
                    COUNTS: EMPTY | int(fault == "fifo")}

        if fault == "normal-busy":
            self.reg.update({CONFIG: NORMAL_MODE, STATUS: NORMAL_BUSY})
        if fault == "divisor":
            self.reg[DIVISOR] = RESET[DIVISOR]

    def attach(self, cpu, base, card):
        self.card, self.base = card, base
        cpu.mem_map(SKU_PAGE, 4096)
        for reg, value in ((ENABLE_H, 0 if self.fault == "no-fuse" else FUSE), (ENABLE_W, DVFS), (DVCO_RESET, 1), (SOURCE, 8)):
            cpu.mem_write(base + reg, struct.pack("<I", value))
        cpu.mem_write(SKU_PAGE + SKU_INFO, struct.pack("<I", 0 if self.fault == "sku" else MOCHA))

        def dfll_read(cpu, off, size, data):
            if off == FREQ and self.fault == "dfll":
                return 0
            if off == PENDING:
                check = self.pending_checks // 2
                self.pending_checks += 1
                return int(self.fault == f"pending-{check}")
            return DFLL_RESET.get(off, 0)

        def reject(*args):
            raise AssertionError("DFLL write")

        cpu.mmio_map(DFLL, 4096, dfll_read, None, reject, None)
        cpu.mmio_map(MASTER, 4096, self.read, None, self.write, None)

    def clock(self, cpu, offset, value):
        assert value == I2C5 and offset in (OPEN, CLOSE, ASSERT, RELEASE)
        self.events.append(offset)
        if offset in (OPEN, CLOSE):
            assert self.gated == (offset == OPEN)
            self.gated = offset == CLOSE and self.fault != "gate"
            cpu.mem_write(self.base + ENABLE_H, struct.pack("<I", FUSE | (0 if self.gated else I2C5)))
        else:
            assert not self.gated and self.reset == (offset == RELEASE)
            self.reset = offset == ASSERT
            cpu.mem_write(self.base + RESET_H, struct.pack("<I", I2C5 if self.reset else 0))
            if self.reset and self.fault != "reset":
                if self.samples:
                    assert (self.card.now - self.sent) % (1 << 32) >= 50
                self.reg.update(RESET)
                self.reg[IRQ] = TX_REQUEST
                self.loaded = False

    def read(self, cpu, off, size, data):
        assert size == 4 and not self.gated and not self.reset
        if off == SL_DELAY:
            self.delay_reads += 1
            if self.fault == "changed" and self.delay_reads > 1:
                return 0
        if off == IRQ:
            self.irq_reads += 1
            if self.fault == "activity" and self.irq_reads >= 4:
                return DONE
        if off == RX:
            assert self.reg[COUNTS] == EMPTY | 1
            self.reg[COUNTS] = EMPTY
            return AUTO if self.samples[-1] == SMPS7_CTRL else self.voltage
        return self.reg.get(off, 0)

    def write(self, cpu, off, size, value, data):
        assert size == 4 and not self.gated and not self.reset
        if off in INHERITED:
            assert self.events[-1] == RELEASE and value == INHERITED[off]
            if self.fault != "lost" or off != DIVISOR:
                self.reg[off] = value
        elif off == LOAD:
            assert value == 1
            self.loaded = self.fault != "load"
            self.reg[LOAD] = int(not self.loaded)
        elif off == IRQ:
            assert value == DONE
            self.reg[IRQ] &= ~value
        else:
            assert off == TX and self.loaded and INHERITED.items() <= self.reg.items()
            self.tx.append(value)
            if len(self.tx) == 7:
                reg = (SMPS7_CTRL, SMPS7_VOLTAGE)[len(self.samples) % 2]
                assert self.tx == [HEADER, 0, PMIC_WRITE_RESTART, reg, HEADER, 0, PMIC_READ_STOP]
                self.tx.clear()
                self.samples.append(reg)
                self.sent = self.card.now
                if self.fault in ("nack", "mixed", "arbitration"):
                    self.reg[IRQ] |= {"nack": NO_ACK, "mixed": NO_ACK | ARBITRATION_LOST,
                                      "arbitration": ARBITRATION_LOST}[self.fault]
                elif self.fault != "timeout":
                    self.reg[IRQ] |= DONE
                    self.reg[COUNTS] |= 1
