"""Export capabilities through each binding and release the returned handles."""
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch


def bridge(Scenario):
    s = Scenario("bridge")
    s.call("set", b"shared\x00store")
    s.call("@share.store")
    s.call("@share.runtime")
    s.call("@share.runtime_control")
    # Releasing exports must leave the source and its peer usable.
    s.call("get", result=b"shared\x00store")
    s.peer("invoke", b"ping", b"pong")
    s.call("invoke", b"ping", b"pong")
    s.run(subset=True)


def modules(Scenario):
    s = Scenario("codecs", peer=False)
    if os.name == "nt":
        # The FFmpeg encoder updater is published by Linux builds only.
        s.error("@share.host.video.encoder", code=3, diagnostic=b"unsupported operation")
        s.call("update_module", result=None)
    else:
        s.call("@share.host.video.encoder")
    s.run(subset=True)

    s = Scenario("keymap")
    s.call("@share.host_input")
    s.call("@share.client_input")
    s.call("@share.client_input_package")
    s.call("@share.client_input_policy")
    s.run(subset=True)

    # The Linux qualification build has neither the Windows/macOS desktop
    # registry nor the Windows VHF module. No device is opened in these cases.
    s = Scenario("devices")
    if os.name == "nt":
        s.call("@share.desktop")
    else:
        s.error("@share.desktop", code=3, diagnostic=b"unsupported operation")
    s.run(subset=True)

    s = Scenario("output")
    s.call("@share.module_pointer")
    s.call("@share.module_desktop")
    if os.name == "nt":
        s.call("@share.module_vhf")
    else:
        s.error("@share.module_vhf", code=3, diagnostic=b"unsupported operation")
    s.run(subset=True)

    s = Scenario("players")
    s.call("@share.client_hud")
    decoder_grant(s, modular=False)
    s.call("@share.client_launcher_input")
    s.call("@share.client_redirection")
    s.run(subset=True)

    # A modular launcher owns the decoder and must retain its authority.
    with patch.dict(os.environ, STREAMING_MODULAR_CLIENT="1"):
        s = Scenario("players")
        decoder_grant(s, modular=True)
        s.run(subset=True)


def client(Scenario, root):
    data, bundled = root / "data", root / "providers"
    data.mkdir()
    bundled.mkdir()
    config = dict(id="org.example.shares", version="1.0.0",
                  private_data=str(data), bundled_plugins=str(bundled))
    s = Scenario("client", {"deferred": True})
    s.error("@share.viewer", diagnostic=b"call initialize first")
    s.call("initialize", dict(config, name="Share test viewer"), None)
    s.call("@share.viewer")
    s.call("plugins.identity", result=config)
    s.run(subset=True)


def native(Scenario, root):
    # check.sh supplies paired in-memory host/session providers.
    data = root / "stream-data"
    data.mkdir()
    config = dict(id="org.example.stream", version="1.0.0",
                  bundled_plugins=str(Path("stream").resolve()))
    s = Scenario("native", dict(config, private_data=str(data)))
    s.call("@share.viewer")
    s.peer("native.authorize", dict(config, contract="host-provider/1"), True)
    s.call("media.open", {"contract": "host-provider/1"}, 1)
    not_ready = b"expected a negotiated, unstarted session"
    s.error("@share.stream", diagnostic=not_ready)
    s.peer("native.authorize", dict(config, contract="session-provider/1"), True)
    video = dict(width=1280, height=720, fps=60, profile="pyrowave10-hdr")
    s.call("media.host.authorize", {"address": "test", "app": "opaque/id"},
           {"video": video, "contacts": True})
    s.call("@share.stream")
    # Releasing the grant must not make the transferred session reusable.
    s.error("@share.stream", diagnostic=not_ready)
    s.call("media.close", result=None)
    s.run(subset=True)


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as root, patch.dict(os.environ):
        for key in ("STREAMING_MODULES", "STREAMING_MODULAR_HOST", "STREAMING_MODULAR_CLIENT"):
            os.environ.pop(key, None)
        bridge(Scenario)
        modules(Scenario)
        client(Scenario, Path(root))
        native(Scenario, Path(root))


def decoder_grant(s, modular):
    if os.name == "nt":
        s.error("@share.client_decode", code=3, diagnostic=b"unsupported operation")
    elif modular:
        s.error("@share.client_decode", code=2, diagnostic=b"core module operation failed")
    else:
        s.call("@share.client_decode")
