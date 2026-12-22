"""K0P1 is a separate dev measurement, never an interpretation of K0BR."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from app_profile import decode


def record(**changes):
    words = [0x4B305031, 78, *range(1, 13), 0x04080000, 0, 163200000, 1, 0, 1,
             2, 4, 171, 1, 1, 1, 1, 2, 3, 5, 6, 1, 0x1000, 17600, *([0] * 6)]
    for index, value in changes.items():
        words[int(index)] = value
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

    def test_retry(self):
        actual = decode(record(**{"14": 0x02040000, "15": 0x040A0001, "17": 2,
                                  "18": 163200000}))
        self.assertFalse(actual["valid_for_speed"])
        self.assertEqual(actual["failed_mode"], "hs200")
        self.assertEqual(actual["failure_reason"], "read")

    def test_incomplete_or_inconsistent(self):
        for raw in (record(**{"29": 800}), record()[:-1], record() + " 00000000",
                    *[record(**{str(i): 42}) for i in (0, 1, 14, 21, 39)]):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                decode(raw)
