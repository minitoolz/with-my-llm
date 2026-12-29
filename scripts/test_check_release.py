"""Exercise release validation against disposable Git histories."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

CHECK = Path(__file__).resolve().with_name("check_release.py")


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Release fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.write_version("1.0.0")
        self.commit("base")
        self.git("switch", "-qc", "dev")
        self.write_version("1.0.1")
        self.commit("previous release")
        self.git("switch", "-q", "main")
        self.git("merge", "--no-ff", "-qm", "promote", "dev")
        self.git("switch", "-q", "dev")
        self.write_version("1.0.2")
        self.commit("next release")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, env=self.env, check=True)

    def write_version(self, version):
        package = f'name = "example"\nversion = "{version}"\n'
        (self.root / "Cargo.toml").write_text("[package]\n" + package)
        (self.root / "Cargo.lock").write_text("[[package]]\n" + package)

    def commit(self, message):
        self.git("add", ".")
        self.git("commit", "-qm", message)

    def check(self, *, tag="v1.0.2", promotion=True, error=None):
        args = [sys.executable, str(CHECK), tag]
        if promotion:
            for branch in ("main", "dev"):
                self.git("update-ref", f"refs/remotes/origin/{branch}", branch)
            args.append("--promotion")
        result = subprocess.run(args, cwd=self.root, env=self.env, text=True, capture_output=True)
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)

    def test_previous_promotion_needs_no_reverse_merge(self):
        self.check(promotion=False)
        self.git("switch", "-q", "main")  # Read the version from dev, not the checkout.
        self.check()

    def test_production_only_change(self):
        self.git("switch", "-q", "main")
        (self.root / "hotfix").write_text("production fix")
        self.commit("hotfix")
        self.check(error="main-only changes")

    def test_conflicting_versions(self):
        self.git("switch", "-q", "main")
        self.write_version("1.1.0")
        self.commit("conflict")
        self.check(error="Could not merge")

    def test_tag_and_lock_mismatch(self):
        self.check(tag="v1.0.1", promotion=False, error="matching Cargo.toml")
        self.git("restore", "--source=main", "Cargo.lock")
        self.commit("stale lockfile")
        for promotion in (False, True):
            self.check(promotion=promotion, error="Cargo.lock does not match")


if __name__ == "__main__":
    unittest.main()
