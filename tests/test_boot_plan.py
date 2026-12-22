"""Independent K0KIT v1 wire examples for the release signer."""
from hashlib import sha256
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import boot_plan
import kit_format


class SourceTest(unittest.TestCase):
    def test_source_limits(self):
        for length, prefix, validate in (
            (36, "", kit_format.valid_label), (255, "/", kit_format.valid_path),
            (64, "", kit_format.valid_member),
        ):
            value = prefix + "x" * (length - len(prefix))
            self.assertTrue(validate(value))
            self.assertFalse(validate(value + "x"))
        self.assertTrue(kit_format.valid_path("/x" * 8))
        self.assertFalse(kit_format.valid_path("/x" * 9))


class PlanTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.key = self.root / "test.pem"
        self.output = self.root / "plan"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", self.key],
                       check=True)
        self.kit("working")
        self.kit("trial")
        self.output.write_bytes(b"installed plan")

    def kit(self, role, sizes=(1, 1, 1), patch=None):
        directory = self.root / role
        directory.mkdir(parents=True, exist_ok=True)
        # docs/kit-layouts.md, independently of the production offsets.
        body = bytearray(struct.pack("<8sI8x32s32s64s128s32s32s", b"K0KIT\0\x01\0", 1,
                                     b"other-board", b"host", b"1.0", b"root=/dev/test",
                                     sha256(role.encode()).digest(), b"modules"))
        for name, size in zip(("zImage", "initramfs.cpio.gz", "board.dtb"), sizes):
            data = bytes(size)
            (directory / name).write_bytes(data)
            body += struct.pack("<I32s", size, sha256(data).digest())
        if patch:
            offset, value = patch
            body[offset:offset + len(value)] = value
        record = self.root / "body"
        record.write_bytes(body)
        signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin",
                                             "-inkey", self.key, "-in", record])
        for name in ("kernel-manifest.bin", "kit.bin"):
            (directory / name).write_bytes(body + signature)

    def plan(self, legacy):
        return boot_plan.encode(self.root, self.key, 1, "OS-B", "/working", "/trial",
                                legacy=legacy)

    def test_wire_version_and_manifest_choice(self):
        for legacy, name in [(True, "kit.bin"), (False, "kernel-manifest.bin")]:
            path = self.root / "working" / name
            manifest = path.read_bytes()
            path.unlink()
            with self.assertRaises(FileNotFoundError):
                self.plan(legacy)
            path.write_bytes(manifest)
            signed = self.plan(legacy)
            self.assertEqual(signed[:8], b"K0PLAN" + bytes([1 if legacy else 2, 0]))
            self.assertEqual(signed[288:320], sha256(manifest).digest())

    def test_cli_rejects_bad_file_without_replacing_plan(self):
        cmd = [sys.executable, "-B", boot_plan.__file__, self.root, self.output,
               "--key", self.key, "--generation", "1", "--partition", "OS-B",
               "--working", "/working"]
        section = self.root / "working/zImage"
        for options in ([], ["--legacy"]):
            section.write_bytes(bytes(1))
            subprocess.run(cmd + options, check=True)
            installed = self.output.read_bytes()
            for data in (b"x", b"xx"):
                section.write_bytes(data)
                result = subprocess.run(cmd + options, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"bad kit section size or digest", result.stderr)
                self.assertEqual(self.output.read_bytes(), installed)

    def test_location_and_counter_boundaries(self):
        def sign(label="_APP", path="/working", trial=None, generation=1, limit=0):
            return boot_plan.encode(self.root, self.key, generation, label, path, trial, limit)

        for path in ("/_k", "/.k", "/" + "x" * 62, "/x" * 7):
            self.kit(path[1:])
            self.assertEqual(len(sign("." * 36, path, "/trial", (1 << 64) - 1, 255)), 576)
        for args in ({"label": "x" * 37}, {"label": "invalid/label"}, {"path": "/x" * 8},
                     {"path": "/" + "x" * 63}, {"trial": ""}, {"generation": 0},
                     {"generation": 1 << 64}, {"trial": "/trial", "limit": 256}):
            with self.subTest(args=args), self.assertRaises(ValueError):
                sign(**args)

    def test_canonical_maximum_fields(self):
        for field in ((8, (2**31 - 1).to_bytes(4, "little")), (84, b"v" * 63),
                      (148, b"~" * 127)):
            self.kit("working", patch=field)
            self.assertEqual(len(self.plan(False)), 576)

    def reject(self):
        for legacy in (False, True):
            with self.subTest(legacy=legacy):
                with self.assertRaises(ValueError):
                    self.plan(legacy)

    def test_exact_limits_and_one_byte_over(self):
        mib = 1024 * 1024
        edit = 16 * 1024
        for role in ("working", "trial"):
            with self.subTest(role=role):
                self.kit(role, (17 * mib, mib + edit, 2 * mib - edit))
                for legacy in (False, True):
                    self.assertEqual(len(self.plan(legacy)), 576)
                self.kit(role, (17 * mib, mib + edit + 1, 2 * mib - edit))
                self.reject()
                self.kit(role, (1, 1, 2 * mib - edit + 1))
                self.reject()
                self.kit(role)

    def test_signed_but_malformed_fields(self):
        for offset, value in (
            (0, b"x"), (19, b"x"), (148, bytes([127])), (8, bytes(4)), (8, (1 << 31).to_bytes(4, "little")), (12, b"x"),
            (20, bytes(32)), (52, b"s" * 32), (84, b"-bad"), (84, b"v" * 64),
            (148, b"\0"), (148, b"\n"), (148, b"cmd\0trash"), (148, b"A" * 128),
            (276, bytes(32)), (308, bytes(32)),
        ):
            for role in ("working", "trial"):
                with self.subTest(role=role, offset=offset, value=value):
                    self.kit(role, patch=(offset, value))
                    self.reject()
                    self.kit(role)
        # Match both profiles to isolate field validation from the role check.
        for patch in ((20, bytes(32)), (52, b"s" * 32)):
            self.kit("working", patch=patch)
            self.kit("trial", patch=patch)
            self.reject()
        self.kit("working")
        self.kit("trial", (1, 0, 1))
        self.reject()
