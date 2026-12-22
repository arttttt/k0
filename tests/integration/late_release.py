"""Inject failures between the last split read and release of the host."""
from pathlib import Path
import sys
import tempfile

import normal_boot
from plan_boot import REQUEST, boot_result, encode
from probe_image import unpack
from ram_pair import kit_pair, overlay, repack
import release
from split_kit import prepare_kits


class LateFailure(release.Card):
    # After the complete DTB appears, the direct path polls once at
    # restore. The signed path polls twice more during Linux preparation.
    PLAN_CLEANUP_CLOCK = 4
    DIRECT_CLEANUP_CLOCK = 2
    SESSION_JUMP_US = 59_000_000
    CLEANUP_JUMP_US = 3_000_000

    def __init__(self, disk, image, signed, poll):
        super().__init__(disk, False)
        self.signed = signed
        self.poll = poll
        self.name = f"{'plan' if signed else 'direct'} poll {poll or 'close'}"
        self.ticks = 0
        self.injected = False
        self.tree = unpack(image)[2]
        _, self.start, self.end = release.destinations(image)

    def setup_car(self, cpu, base):
        pass  # Default SDR configuration.

    def command(self, value):
        super().command(value)
        if not self.poll and self.commands.count(0) == 2 and not self.injected:
            self.now += self.CLEANUP_JUMP_US
            self.irq = 0  # Lose the CMD0 response even with the display clock.
            self.injected = True

    def read(self, cpu, off, size, data):
        if not self.signed:
            self.ticks = 0
        return super().read(cpu, off, size, data)

    def write(self, cpu, off, size, value, data):
        if not self.signed:
            self.ticks = 0
        return super().write(cpu, off, size, value, data)

    def timer(self, cpu, off, size, data):
        if self.poll and not self.injected and not self.fifo and self.commands[-1:] in ([17], [13]):
            if self.signed:
                ready = self.ticks or b"K0BR" in cpu.mem_read(self.start, self.end - self.start)
            else:
                tail = self.tree[-32:]
                ready = cpu.mem_read(self.start + len(self.tree) - len(tail), len(tail)) == tail
            if ready:
                self.ticks += 1
                if self.ticks == self.poll:
                    self.injected = True
                    self.now += self.SESSION_JUMP_US
        return super().timer(cpu, off, size, data)

    def check(self, trace=None):
        assert self.injected, self.name
        if not self.poll:
            assert self.commands.count(0) == 2 and self.reads
            return self.reads
        return super().check(trace, timed_out=self.poll < (self.PLAN_CLEANUP_CLOCK if self.signed else self.DIRECT_CLEANUP_CLOCK))


def run(tmp, control):
    base = control.read_bytes()
    kernel, _, tree = unpack(base)
    (tmp / "zImage").write_bytes(kernel)
    key, working, _ = prepare_kits(tmp, tmp)
    binary = tmp / "out/mocha/k0.bin"
    plan = encode(tmp / "root", key, 1, "APP", working.path)
    (tmp / "root/kernels/boot-plan.bin").write_bytes(plan)
    tree = overlay(tree, REQUEST)
    (tmp / "control.img").write_bytes(repack(base, kernel, tree))
    (tmp / "k0.img").write_bytes(repack(base, binary.read_bytes(), tree))
    kit_pair(tmp, control, binary, working, working.record_digest(tmp), True, True, True)
    disk = release.make_volume(tmp, sectors=131072)
    # First poll after editing, port deadline, controller deadline, cleanup clock.
    # Direct downloads begin hashing after restore. Zero fails cleanup itself.
    for signed, success in ((True, LateFailure.PLAN_CLEANUP_CLOCK), (False, LateFailure.DIRECT_CLEANUP_CLOCK)):
        for poll in range(success + 1):
            card = LateFailure(disk, working.image, signed, poll)
            valid = poll == success
            case = "valid" if valid else "late-timeout" if poll else "failed-close"
            report = boot_result(plan, int(valid), 0 if valid else 3, kernel) if signed else None
            normal_boot.exercise(tmp, tmp if signed else tmp / "1234abcd", working.image,
                                 disk, case, None, split=True, full=True, result=report, model=card)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        run(Path(directory), Path(sys.argv[1]))
