"""K0P1 is a separate dev measurement, never an interpretation of K0BR."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from app_profile import decode


def record(**changes):
    words = [0x4B305031, 78, *range(1, 13), 4, 8, 163200000, 1, 0, 1,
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
        self.assertEqual(actual["sectors"], 173)
        self.assertTrue(actual["icache"])
        self.assertFalse(actual["dcache"])

    def test_incomplete_or_inconsistent(self):
        for raw in (record()[:-1], record() + " 00000000",
                    *[record(**{str(i): 42}) for i in (0, 1, 14, 15, 21, 39)]):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                decode(raw)
