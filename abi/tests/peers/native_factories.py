"""Test native provider selection, preflight and both factory lifecycles."""
import os
from pathlib import Path


def native_factories(Scenario):
    layer_size, pad_size = map(int, Path("table-sizes").read_text().split())
    private = Path("factory-state").resolve()
    private.mkdir(exist_ok=True)
    config = dict(id="org.example.factory", version="1.0.0",
                  bundled_plugins=str(Path("layer-package").resolve()))
    contract, role, ident = "video-filter/1", "video-filter", "core.video-filter.test"
    request = dict(contract=contract, width=2, height=2, format=1, fps=60)
    module = dict(id=ident, contract=contract, claims=[role], capabilities=256,
                  version=1, size=layer_size)
    s = Scenario("native", dict(config, private_data=str(private)))
    s.call("layout", contract, dict(can_support=True, extra=True,
                                    layout=[role, "core.video-filter", "dll" if os.name == "nt" else "so"]))
    s.call("selected", contract, 1)
    s.call("arrange", contract, dict(chain={role: [ident]},
                                     providers=[dict(id=ident, claims=[role], next=[])]))
    s.peer("native.authorize", dict(config, contract="check_media"), True)
    s.call("check_media", result=[dict(id=ident, contract=contract, abi=1)])
    s.call("setting", [{"lead": 42}, "lead"], "42")
    s.peer("native.settings", reply=b"settings")
    s.call("settings.borrow", {"lead": 42}, b"settings")

    s.peer("native.authorize", dict(config, contract=contract), True)
    s.call("media.open", request, 1)
    s.call("media.len", result=1)
    s.call("media.empty", result=False)
    s.call("media.active", result=[0])
    s.call("media.claim", [role, 0], 0)
    s.call("media.validate", 6, None)
    s.peer("native.media", 0, b"session")
    s.call("media.borrow", 0, b"session")
    s.call("media.disable", 0, False)
    s.call("media.active", result=[])
    s.call("media.len", result=1)
    s.call("media.close", result=None)

    # Open the same selected filter as a staged list. The answer callback
    # sees the identical module description later read from the instance.
    s.peer("native.authorize", dict(config, contract=contract), True)
    s.call("factories.load", contract, None)
    s.call("factories.empty", result=False)
    s.call("factories.open", request, None)
    s.call("plugins.modules", result=[module])
    s.call("plugins.running", result=[0])
    s.call("plugins.chain", role, [0])
    s.peer("native.answer", module, True)
    s.call("plugins.answer", role, 0)
    s.call("instance.module", [0, None], module)
    s.call("instance.reset", [0, None], None)
    s.call("instance.check", [0, 0], None)
    s.call("instance.feedback", [0, 123], None)
    s.peer("native.media", [0, "ok"], b"instance")
    s.call("instance.borrow", [0, "ok"], b"instance")
    s.call("plugins.reset", result=None)
    s.call("plugins.disable", 0, False)
    s.call("plugins.running", result=[])
    s.call("factory.close", result=None)
    s.run(prefix=("factories.", "plugins.", "instance.", "setting", "media.borrow"))

    # A single controller factory lets us confirm the pre-open table
    # survives the handoff intact and carries its full data-view tail.
    config = dict(config, bundled_plugins=str(Path("pad-package").resolve()))
    contract, role, ident = "controller-source/1", "controller-source", "core.controller-source.test"
    module = dict(id=ident, contract=contract, claims=[role], capabilities=32 | 256 | 1024,
                  version=1, size=pad_size)
    s = Scenario("native", dict(config, private_data=str(private)))
    s.call("playback_selection", contract, dict(config={}, id=ident, next=[]))
    s.peer("native.authorize", dict(config, contract=contract), True)
    s.call("factory.prepare", contract, None)
    s.call("factory.module", result=module)
    s.call("factory.open", {"contract": contract}, None)
    s.call("instance.module", [0, None], module)
    s.call("factory.close", result=None)
    s.run(prefix=("factory.", "playback_selection"))
