"""Black-box checks for the standalone boot report reader."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


READER = Path(__file__).resolve().parents[1] / "tools/k0br.py"
PLAN = bytes(range(32))
TRIAL = bytes(range(32, 64))
WORKING = bytes(range(64, 96))
KERNEL = bytes(range(96, 128))


def report(reason=0, role=2, requested=2, pending=False):
    # Independent byte offsets from the K0BR v1 wire format.
    raw = bytearray(128)
    raw[:8] = b"K0BR\x01" + bytes([1 if role else 2, role, reason])
    raw[16:48] = (KERNEL, WORKING, TRIAL)[role]
    raw[82] = 1
    if requested:
        raw[8:16] = (2**40 + 3).to_bytes(8, "big")
        raw[48:80] = PLAN
        raw[81] = int(requested == 2)
        raw[83] = requested
        raw[88:120] = TRIAL if requested == 2 else WORKING
    if pending:
        raw[80] = 1
        raw[84:88] = (30000).to_bytes(4, "big")
    return raw


def run_reader(*args, data=b""):
    return subprocess.run([sys.executable, "-I", READER, *args], input=data, capture_output=True)


class BootReport(unittest.TestCase):
    def test_file_matches_stdin_and_leaves_report_untouched(self):
        raw = report(pending=True)
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "k0,boot-result"
            path.write_bytes(raw)
            result = run_reader("--lang", "ru", path)
            self.assertEqual(path.read_bytes(), raw)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, run_reader("--lang", "ru", "-", data=raw).stdout)
        output = result.stdout.decode()
        for field in ("APP / trial", "Попытка  1/1", "30000 мс", str(2**40 + 3),
                      "dev", PLAN.hex(), TRIAL.hex()):
            self.assertIn(field, output)

    def test_reasons_and_actual_identity(self):
        for reason, role, requested, description in [
            (0, 1, 1, "Selected"),
            (1, 1, 2, "override"),
            (2, 0, 0, "Plan unavailable"),
            (3, 0, 2, "Storage"),
            (4, 1, 2, "incompatible"),
            (5, 0, 1, "Working kit"),
            (6, 1, 2, "accounting"),
            (7, 1, 2, "Reset cause unknown"),
            (8, 1, 2, "Watchdog"),
            (9, 0, 2, "commit"),
            (9, 1, 2, "commit"),
        ]:
            with self.subTest(reason=reason, role=role):
                raw = report(reason, role, requested)
                raw[82] = 0
                result = run_reader("--lang", "en", "-", data=raw)
                self.assertEqual(result.returncode, 0, result.stderr)
                output = result.stdout.decode()
                self.assertIn(f"Reason [{reason}]", output)
                self.assertIn(description, output)
                self.assertIn("public", output)
                self.assertIn("APP / working" if role else "LNX / embedded", output)
                self.assertIn((WORKING if role else KERNEL).hex(), output)
                if requested == 2:
                    self.assertIn(TRIAL.hex(), output)
                if not requested:
                    self.assertIn("unknown", output)
                    self.assertNotIn("plan.bin", output)

    def test_no_ticket_does_not_imply_confirmation(self):
        for limit in (0, 1):
            raw = report()
            raw[81] = limit
            result = run_reader("--lang", "en", "-", data=raw)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"No pending ticket", result.stdout)
            self.assertNotIn(b"confirmed", result.stdout)

    def test_missing_and_invalid_input(self):
        with tempfile.TemporaryDirectory() as work:
            missing = run_reader(Path(work) / "absent")
            self.assertEqual(missing.returncode, 1)
            self.assertNotIn(b"Traceback", missing.stderr)
        good = report(pending=True)
        invalid = [b"", bytes(128), good[:-1], good + b"x",
                   report(3, 1, 2), report(4, 1, 1), report(7, 0, 2)]
        for offset, value in [(0, 0), (4, 2), (5, 2), (6, 9), (7, 99), (7, 4), (80, 2),
                              (80, 0), (82, 2), (83, 0), (88, 0), (127, 1)]:
            bad = good.copy()
            bad[offset] = value
            invalid.append(bad)
        for raw in invalid:
            with self.subTest(prefix=raw[:8], size=len(raw)):
                result = run_reader("-", data=raw)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertEqual(result.stdout, b"")
                self.assertIn(b"k0br:", result.stderr)
                self.assertNotIn(b"Traceback", result.stderr)


if __name__ == "__main__":
    unittest.main()
