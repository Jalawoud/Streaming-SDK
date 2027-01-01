"""Exercise the compiled SDK selector and a real child installer without a live release."""
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

from bundle import build
import evergreen
from test_setup import engine


class Response(io.BytesIO):
    def __init__(self, data=b"", redirect=None, status=200):
        super().__init__(data)
        self.status = 302 if redirect else status
        self.redirect = redirect
        self.length = len(data)

    def getheader(self, name):
        return self.redirect

    def read1(self, size):
        block = super().read1(size)
        self.length -= len(block)
        return block


def release(product, tag, data=b"abc"):
    name = product + "Setup.run"
    url = f"https://github.com/Nonary/{product}/releases/download/{tag}/{name}"
    asset = dict(state="uploaded", name=name, browser_download_url=url, size=len(data),
                 digest="sha256:" + hashlib.sha256(data).hexdigest())
    return dict(tag_name=tag, draft=False, prerelease=False, immutable=True, assets=[asset])


def page(*items):
    return Response(json.dumps(items).encode())


class EvergreenTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.enterContext(patch.dict(os.environ, HOME=temp.name, XDG_CACHE_HOME=temp.name,
                                     XDG_CONFIG_HOME=temp.name, XDG_DATA_HOME=temp.name))
        self.connection = self.enterContext(patch("http.client.HTTPSConnection"))
        self.response = self.connection.return_value.getresponse
        self.script = self.root / "launch"
        self.script.write_text("#!/bin/sh\nexit 0\n")
        self.original = self.make("Tsuki", "1.0.0")
        self.stop = threading.Event()

    def make(self, product, version, **flags):
        out = self.root / (product + version + str(len(list(self.root.iterdir()))) + ".run")
        build(out, product, version, product, {"launch": self.script, "icon.png": self.script},
              {"launch"}, ["launch"], **flags)
        return engine.Installer(out)

    def discovery(self, channel="Stable", setup=None):
        obj = evergreen.Discovery(setup or self.original, channel, self.stop)
        self.addCleanup(obj.close)
        return obj

    def test_pagination_and_channels(self):
        stable = release("Tsuki", "v1.1.0")
        beta = release("Tsuki", "v1.2.0-beta.3")
        self.response.side_effect = [page(*([beta]*100)), page(stable), page(stable, beta)]
        self.assertEqual(self.discovery().find().version, "1.1.0")
        self.assertEqual(self.discovery("Pre-Release").find().version, "1.2.0")
        self.assertIn("page=2", self.connection.return_value.request.call_args_list[1].args[1])
        self.assertEqual(evergreen.initial({"prerelease": True}, None), "Pre-Release")
        with self.assertRaises(ValueError):
            evergreen.bundled({"prerelease": True}, "Stable")

    def test_ineligible(self):
        invalid = [release("Tsuki", tag) for tag in
                   ("v0.9.9", "1.0.0", "1.1.0-beta", "v2.3", "v256.1.2", "v1.1.65536")]
        invalid.append(release("Amaterasu", "v4.0.0"))
        for field, value in (("immutable", False), ("draft", True), ("prerelease", True)):
            invalid.append(dict(release("Tsuki", "2.0.0"), **{field: value}))
        for field, value in (("digest", None), ("size", 0), ("size", (512 << 20)+1),
                             ("state", "new"), ("name", "TsukiSetup.exe"),
                             ("browser_download_url", "https://example.org/TsukiSetup.run")):
            item = release("Tsuki", "v2.0.0")
            item["assets"][0][field] = value
            invalid.append(item)
        dup = release("Tsuki", "2.0.0")
        dup["assets"] *= 2
        self.response.return_value = page(*invalid, dup)
        self.assertIsNone(self.discovery().find())

    def test_malformed_and_redirects(self):
        for response in (Response(b"{"), Response(b"[]", status=403),
                         Response(redirect="https://release-assets.githubusercontent.com/")):
            self.response.return_value = response
            with self.assertRaises((OSError, ValueError)):
                self.discovery().find()
        for target in ("http://release-assets.githubusercontent.com/a",
                       "https://example.org/", "https://release-assets.githubusercontent.com:444/"):
            self.response.side_effect = [page(release("Tsuki", "2.0.0")), Response(redirect=target)]
            d = self.discovery()
            with self.assertRaises(ValueError):
                d.download(d.find(), lambda *_: None)

    def test_reject_bad_payload(self):
        for data, advertised in [(b"a", b"abc"), (b"abcd", b"abc"), (b"abd", b"abc"),
                                 (b"abc", b"abc")]:
            self.response.side_effect = [page(release("Tsuki", "2.0.0", advertised)), Response(data)]
            d = self.discovery()
            with self.assertRaises(ValueError):
                d.download(d.find(), lambda *_: None)
        for app in (self.make("Amaterasu", "2.0.0"), self.make("Tsuki", "2.0.1"),
                    self.make("Tsuki", "2.0.0", preview=True),
                    self.make("Tsuki", "2.0.0", prerelease=True)):
            data = app.source.read_bytes()
            self.response.side_effect = [page(release("Tsuki", "2.0.0", data)), Response(data)]
            d = self.discovery()
            with self.assertRaisesRegex(ValueError, "identity"):
                d.download(d.find(), lambda *_: None)
        self.assertFalse(self.original.root.exists())

    def test_failure_requires_explicit_fallback(self):
        self.response.side_effect = OSError("offline")
        with patch.object(sys, "argv", [str(self.original.source), "--install"]):
            with self.assertRaisesRegex(RuntimeError, "--bundled"):
                engine.main()
            self.assertFalse(self.original.root.exists())
            sys.argv.append("--bundled")
            engine.main()
            sys.argv[:] = [sys.argv[0], "--remove"]
            engine.main()
        self.assertEqual(self.connection.call_count, 1)
        self.stop.set()
        with self.assertRaises(InterruptedError):
            self.discovery().find()

    def test_changed_after_verification(self):
        data = self.make("Tsuki", "2.0.0").source.read_bytes()
        self.response.side_effect = [page(release("Tsuki", "2.0.0", data)), Response(data)]
        d = self.discovery()
        path = d.download(d.find(), lambda *_: None)
        path.unlink()
        path.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "changed before launch"):
            d.launch(path, [])

    def test_both_handoffs(self):
        for name, beta in (("Tsuki", False), ("Amaterasu", True)):
            app = self.make(name, "1.0.0")
            app.run("install")
            child = self.make(name, "2.0.0", prerelease=beta)
            data = child.source.read_bytes()
            tag = "v2.0.0-beta.1" if beta else "v2.0.0"
            self.response.side_effect = [page(release(name, tag, data)),
                                         Response(redirect="https://release-assets.githubusercontent.com/asset"),
                                         Response(data)]
            with patch.object(sys, "argv", [str(app.source), "--install", "--no-desktop",
                                            "--channel", "Pre-Release"]):
                self.assertEqual(engine.main(), 0)
            self.assertEqual(app.current()["version"], "2.0.0")
            self.assertEqual(evergreen.initial(app.info, app.current()), "Pre-Release")
            self.assertFalse(list(self.root.glob("nonary-setup-*")))
            with self.assertRaises(ValueError):
                app.run("install")
            app.run("remove")


if __name__ == "__main__":
    unittest.main()
