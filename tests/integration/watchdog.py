"""Check the ARM register snapshot against the Tegra K1 timer contract."""
ENABLE = 1 << 31
PERIODIC = 1 << 30
PMC_TO_CAR = 1 << 15
TIMER5 = 5
ENABLED = 1
START = 1
SYSTEM_RESET = 4
RELOAD = 250_000
PERIOD = 30
RESET_TICKS = SYSTEM_RESET * PERIOD


class Counter:
    """One running periodic TMR5. START reloads WDT0 without restarting TMR5."""

    def __init__(self, ptv, cfg, first_tick):
        self.tick = (ptv & ((1 << 29) - 1)) + 1
        self.period = (cfg >> 4) & 0xff
        self.next_tick = first_tick
        self.ticks = 0

    def advance(self, now):
        if now >= self.next_tick:
            elapsed = 1 + (now - self.next_tick) // self.tick
            self.ticks += elapsed
            self.next_tick += elapsed * self.tick
        return self.ticks < SYSTEM_RESET * self.period

    def command(self, now, value):
        assert value == START
        if not self.advance(now):
            return False
        self.ticks = 0
        return True


def check_handoff(registers, timeout_ms):
    ptv, cfg, status = registers
    assert ptv == ENABLE | PERIODIC | RELOAD
    assert cfg == PMC_TO_CAR | (PERIOD << 4) | TIMER5
    assert status & ENABLED
    assert timeout_ms == 30_000
    # TMR5 is already running at START. Cover both extremes of its phase.
    tick_us = RELOAD + 1
    for first_tick in (1, tick_us):
        reset = first_tick + (RESET_TICKS - 1) * tick_us
        stalled = Counter(ptv, cfg, first_tick)
        assert stalled.advance(reset - 1)
        assert not stalled.command(reset, START)
        # Last possible ping and an illustrative early takeover by the OS.
        for ping in (reset - 1, 5_000_000):
            alive = Counter(ptv, cfg, first_tick)
            assert alive.command(ping, START)
            assert alive.advance(reset)
            assert not alive.advance(ping + RESET_TICKS * tick_us)
