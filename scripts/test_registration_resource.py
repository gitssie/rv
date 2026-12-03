"""Host-only checks for versioned resource integrity and publication boundaries."""
import hashlib
import json
from pathlib import Path
import tempfile
import subprocess
import sys
import unittest
import zipfile
from registration_resource import MANIFEST, fingerprint, json_bytes, package, validate


class ResourceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / "source"
        files = {
            "vinted/pyproject.toml": b'[project]\nversion="0.1.0"\n',
            "vinted/uv.lock": b'version = 1\n',
            "vinted/vinted/rv_bridge.py": b'# bridge fixture\n',
            "zxtouch/pyproject.toml": b'[project]\nversion="0.1.0"\n',
            "zxtouch/zxtouch/__init__.py": b'# SDK fixture\n',
            "zxtouch/LICENSE.upstream": b'License fixture\n',
        }
        for name, data in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.manifest = {"format_version": 1,
            "packages": {name: {"version": "0.1.0", "revision": char * 40}
                         for name, char in [("vinted", "a"), ("zxtouch", "b")]},
            "files": {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}}
        self.save_manifest()

    def save_manifest(self):
        self.manifest["resource_id"] = fingerprint(self.manifest)
        (self.root / MANIFEST).write_bytes(json_bytes(self.manifest))

    def test_reproducible_archive_records_versions_license_and_checksums(self):
        first = package(self.root, Path(self.temp.name) / "first")
        second = package(self.root, Path(self.temp.name) / "second")
        self.assertEqual(first.name, second.name)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        with zipfile.ZipFile(first) as zipped:
            self.assertEqual(set(zipped.namelist()),
                {"registration/" + name for name in [*self.manifest["files"], MANIFEST]})
            self.assertEqual(json.loads(zipped.read("registration/" + MANIFEST)), self.manifest)
        for line in (first.parent / "SHA256SUMS-registration.txt").read_text().splitlines():
            digest, name = line.split("  ")
            self.assertEqual(hashlib.sha256((first.parent / name).read_bytes()).hexdigest(), digest)

    def test_modified_source_cannot_be_published_with_old_manifest(self):
        (self.root / "vinted/vinted/rv_bridge.py").write_text("changed\n")
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            validate(self.root)

    def test_unlisted_credentials_or_runtime_files_are_rejected(self):
        for name in ["vinted/.env", "vinted/emails/private.md", "zxtouch/zxtouch/__pycache__/x.pyc"]:
            with self.subTest(name=name):
                path = self.root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("private fixture")
                with self.assertRaisesRegex(ValueError, "Unexpected"):
                    validate(self.root)
                path.unlink()

    def test_manifest_cannot_authorize_a_private_file(self):
        (self.root / ".env").write_bytes(b"fixture")
        self.manifest["files"][".env"] = hashlib.sha256(b"fixture").hexdigest()
        self.save_manifest()
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            validate(self.root)

    def test_changed_manifest_requires_a_matching_fingerprint(self):
        self.manifest["packages"]["vinted"]["revision"] = "c" * 40
        (self.root / MANIFEST).write_bytes(json_bytes(self.manifest))
        with self.assertRaisesRegex(ValueError, "fingerprint"):
            validate(self.root)

    def test_missing_bridge_is_rejected(self):
        (self.root / "vinted/vinted/rv_bridge.py").unlink()
        with self.assertRaisesRegex(ValueError, "differ"):
            validate(self.root)

    def test_symbolic_link_is_rejected(self):
        path = self.root / "vinted/vinted/rv_bridge.py"
        target = self.root.parent / "external.py"
        target.write_bytes(path.read_bytes())
        path.unlink()
        path.symlink_to(target)
        with self.assertRaisesRegex(ValueError, "symbolic link"):
            validate(self.root)


class SyncTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for name in ["vinted", "zxtouch"]:
            source = self.root / name
            (source / name).mkdir(parents=True)
            (source / name / "__init__.py").write_text("# fixture\n")
            (source / "pyproject.toml").write_text('[project]\nversion = "0.1.0"\n')
            (source / ("uv.lock" if name == "vinted" else "LICENSE.upstream")).write_text("fixture\n")
            for args in [["init", "-q"], ["add", "."],
                         ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture"]]:
                subprocess.run(["git", "-C", str(source), *args], check=True, capture_output=True)

    def sync_check(self):
        return subprocess.run([sys.executable, str(Path(__file__).with_name("sync-registration-runtime.py")),
            "--source", str(self.root), "--check"], capture_output=True, text=True)

    def test_locally_deleted_committed_source_is_not_silently_omitted(self):
        (self.root / "vinted/vinted/__init__.py").unlink()
        result = self.sync_check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing committed source: vinted/vinted/__init__.py", result.stderr)

    def test_locally_modified_source_is_not_published_as_head(self):
        (self.root / "vinted/vinted/__init__.py").write_text("# uncommitted\n")
        result = self.sync_check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Commit runtime source before publishing", result.stderr)


if __name__ == "__main__":
    unittest.main()
