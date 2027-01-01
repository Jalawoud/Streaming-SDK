"""Offline lifecycle tests. Never install into the running desktop profile."""
import fcntl
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from bundle import build

spec = importlib.util.spec_from_file_location("installer", Path(__file__).with_name("__main__.py"))
engine = importlib.util.module_from_spec(spec)
spec.loader.exec_module(engine)


class SetupTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.home = self.base / 'data $100% with spaces'
        self.desktop = self.base / "Desktop"
        self.desktop.mkdir()
        self.enterContext(patch.dict(os.environ, HOME=str(self.base), XDG_DATA_HOME=str(self.home)))
        self.enterContext(patch.object(engine, "desktop_dir", return_value=self.desktop))
        self.v1 = self.create("1.0.0", "first")
        self.v2 = self.create("1.0.1", "second")
        self.launch = self.v1.root / "launch"

    def create(self, version, message):
        source = self.base / message
        source.write_text(f"#!/bin/sh\necho {message}\n")
        target = source.with_suffix(".run")
        build(target, "Example", version, "Example", {"icon.png": source, "launch": source},
              {"launch"}, ["launch", "test"])
        return engine.Installer(target)

    def test_lifecycle(self):
        data = self.home / "Example/profile"
        data.parent.mkdir(parents=True)
        data.write_text("profile")
        self.v1.run("install", True)
        self.assertTrue(self.v1.desktop.is_file())
        subprocess.run(["desktop-file-validate", self.v1.menu], check=True)
        self.launch.write_bytes(b"damaged")
        self.v1.run("install")
        self.assertIn("first", self.launch.read_text())
        self.v2.run("install")
        self.assertIn("second", self.launch.read_text())
        self.assertTrue(self.v2.desktop.is_file())
        with self.assertRaises(ValueError):
            self.v1.run("install")
        self.v2.run("remove")
        for item in (self.launch, self.v2.root, self.v2.menu, self.v2.desktop):
            self.assertFalse(item.exists())
        self.assertEqual(data.read_text(), "profile")

    def test_reject_same_version_collision(self):
        self.v1.run("install")
        with self.assertRaises(ValueError):
            self.create("1.0.0", "other").run("install")
        self.assertIn("first", self.launch.read_text())

    def test_preserve_unowned_content(self):
        self.v1.run("install")
        extra = self.v1.root / "saves"
        extra.write_text("keep")
        with self.assertRaises(ValueError):
            self.v1.run("remove")
        self.assertEqual(extra.read_text(), "keep")

    def test_shortcut_conflict_and_symlink(self):
        self.v1.desktop.write_text("other")
        with self.assertRaises(ValueError):
            self.v1.run("install", True)
        self.assertFalse(self.v1.root.exists())
        self.v1.root.symlink_to(self.desktop)
        with self.assertRaises(ValueError):
            self.v1.run("install")
        self.assertEqual(self.v1.desktop.read_text(), "other")

    def test_busy(self):
        self.v1.run("install")
        with (self.v1.root.parent / ".Example.lock").open() as lock:
            fcntl.flock(lock, fcntl.LOCK_SH)
            with self.assertRaises(ValueError):
                self.v2.run("install")
            with self.assertRaises(ValueError):
                self.v1.run("remove")

    def test_rollback(self):
        self.v1.run("install")
        real = engine.write_file
        def inject(path, data, mode):
            if path == self.v1.desktop:
                raise OSError("shortcut failed")
            real(path, data, mode)
        with patch.object(engine, "write_file", inject), self.assertRaises(OSError):
            self.v2.run("install", True)
        self.assertIn("first", self.launch.read_text())
        self.assertEqual(self.v1.menu.read_bytes(), self.v1.shortcut())
        self.assertFalse(self.v1.desktop.exists())

    def test_check_and_extract(self):
        self.v1.run("check")
        folder = self.base / "copy"
        self.v1.run("extract", folder=folder)
        self.assertTrue((folder / "launch").is_file())
        self.assertFalse(self.v1.menu.exists())
        self.assertFalse(self.v1.root.exists())
        with self.assertRaises(ValueError):
            self.v1.run("extract", folder=folder)

    def test_damage_and_traversal(self):
        self.v1.run("install")
        for name in ("launch", "../escape"):
            bad = self.base / "damaged.run"
            info = dict(self.v2.info)
            info["files"] = dict(info["files"])
            info["files"][name] = [3, "0"*64, True]
            info["files"].pop("icon.png")
            if name != "launch":
                info["files"].pop("launch")
            with zipfile.ZipFile(bad, "w") as out:
                out.writestr("setup.json", json.dumps(info))
                out.writestr("app/icon.png", b"icon")
                out.writestr("app/" + name, b"bad")
            with self.assertRaises(ValueError):
                engine.Installer(bad).run("install")
            self.assertIn("first", self.launch.read_text())


if __name__ == "__main__":
    unittest.main()
