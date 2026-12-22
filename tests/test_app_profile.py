"""K0P1 is a separate dev measurement, never an interpretation of K0BR."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from app_profile import FIELDS, PHASES, RAM, decode

HEADER = ("magic", "total")
HS200_X8 = int.from_bytes(bytes([4, 8, 0, 0]), "big")
SDR_X4 = int.from_bytes(bytes([2, 4, 0, 0]), "big")
READ_FAILURE = int.from_bytes(bytes([4, 10, 0, 1]), "big")


def record(**changes):
    words = [0x4B305031, 78, *range(1, 13), HS200_X8, 0, 163200000, 1, 0, 1,
             2, 4, 171, 1, 1, 1, 1, 2, 3, 5, 6, 1, 0x1000, 17600, *([0] * 6)]
    for index, value in changes.items():
        words[(HEADER + PHASES + FIELDS + RAM).index(index)] = value
    return " ".join(f"{word:08x}" for word in words)


class AppProfile(unittest.TestCase):
    def test_complete(self):
        actual = decode(record())
        self.assertEqual(actual["total_us"], 78)
        self.assertEqual(actual["phases_us"]["verify"], 10)
        self.assertEqual(actual["mode"], "hs200")
        self.assertEqual(actual["requested_sectors"], 173)
        self.assertTrue(actual["icache"])
        self.assertFalse(actual["dcache"])

        self.assertTrue(actual["valid_for_speed"])
        self.assertEqual(sum(actual["nested_pio_us"].values()) + actual["outside_pio_us"], 78)

    def test_ram(self):
        def sample(reserved=0, source=32, target=0, flags=7):
            packed = int.from_bytes(bytes([reserved, source, target, flags]), "big")
            return decode(record(bytes=4096, checks=packed))
        stats = sample()
        self.assertEqual(stats["ram_bench"]["source_offset"], 32)
        self.assertEqual(stats["ram_bench"]["checks"], 7)
        self.assertFalse(stats["valid_for_speed"])
        for bad in (dict(flags=6), dict(source=64), dict(target=64), dict(reserved=1)):
            with self.subTest(**bad), self.assertRaises(ValueError):
                sample(**bad)

    def test_retry(self):
        actual = decode(record(setting=SDR_X4, failure=READ_FAILURE, sessions=2,
                               failed_hz=163200000))
        self.assertFalse(actual["valid_for_speed"])
        self.assertEqual(actual["failed_mode"], "hs200")
        self.assertEqual(actual["failure_reason"], "read")

    def test_incomplete_or_inconsistent(self):
        for raw in (record(wait_us=800), record()[:-1], record() + " 00000000",
                    record(failure=10 << 16), record(setting=HS200_X8 | 1),
                    record(setting=0), record(hz=0),
                    *[record(**{key: 42}) for key in ("magic", "total", "setting", "cmd18", "checks")]):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                decode(raw)
