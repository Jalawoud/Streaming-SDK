"""Verify controller telemetry and feedback against the same C provider."""
from pathlib import Path


def native_pads(Scenario):
    private = Path.cwd() / "pad-data"
    private.mkdir(exist_ok=True)
    config = dict(id="org.example.pads", version="1.0.0",
                  bundled_plugins=str(Path.cwd() / "pad-package"))
    s = Scenario("native", dict(config, private_data=str(private)))
    s.peer("native.authorize", dict(config, contract="controller-source/1"), True)
    s.call("media.open", {"contract": "controller-source/1"}, 1)
    caps = "battery battery_at details surface attached attributes feedback payload".split()
    s.call("media.pad.capabilities", result=dict.fromkeys(caps, True))
    s.call("media.pad.count", result=0)
    pad = dict(buttons=0, lt=0, rt=0, lx=0, ly=0, rx=0, ry=0)
    s.call("media.controllers", result=[
        dict(pad, family=4, ry=-99), dict(pad, family=2), dict(pad, family=0),
    ])
    s.call("media.pad.count", result=3)
    s.call("media.pad.attached", 1, True)
    s.call("media.pad.attached", 2, False)
    s.call("media.pad.battery", 0, [3, 255])
    s.call("media.pad.battery", 1, [2, 77])
    s.call("media.pad.battery", 2, None)
    zero = [0.0, 0.0, 0.0]
    s.call("media.pad.surface", 1, dict(fingers=1, contact=[[0.75, 0.0, 0.0], zero]))
    s.call("media.pad.attributes", 76, bytes(75) + b"\r")
    s.call("media.pad.feedback", dict(kind=1, low=7, high=8), None)
    s.call("media.pad.payload", b'{"kind":3,"sequence":9}\n' + bytes(959) + b"\3", None)
    s.call("media.pad.payload", b'{"kind":4}\n' + bytes(4095) + b"\3", None)
    # The fixture sets one bit per properly delivered effect. The large report
    # cannot fit the legacy callback and must pass through the data view.
    s.call("media.pad.details", result=dict(
        device=42, buttons=0b11010, capabilities=0xc93a, fingers=3, motion=1,
        contact=[zero, [0.0, 0.0, 0.25]], sensor=[[-0.5, 0.0, 0.0], zero],
    ))
    s.call("media.reset", result=None)
    s.call("media.pad.count", result=0)
    s.call("media.close", result=None)
    snapshot_methods = ("media.pad.map", "media.pad.feedback_at")
    s.run(prefix="media.pad.", omitted=snapshot_methods)

    config = dict(config, bundled_plugins=str(Path.cwd() / "assist-package"))
    s = Scenario("native", dict(config, private_data=str(private)))
    s.peer("native.authorize", dict(config, contract="controller-source/1"), True)
    s.call("media.open", {"contract": "controller-source/1"}, 1)
    s.call("media.pad.capabilities", result=dict(map=True, feedback_at=True))
    sample = dict(token=123, slot=4, family=2, capabilities=32+8+64+2, lt=128,
                  battery_state=2, battery_percent=6, motion=2, fingers=[1, 0],
                  sensor=[zero, [2.0, -3.0, 0.0]],
                  contact=[[[0.75, 0.0, 0.5], zero], [zero, zero]])
    s.call("media.pad.map", [dict(token=9, slot=0), sample],
           [pad, dict(pad, lt=128, buttons=4096, rx=-384, ry=256)])
    s.call("media.pad.feedback_at", dict(slot=0, token=9, kind=1, low=12000), True)
    s.call("media.pad.feedback_at", dict(slot=4, token=123, kind=1, low=12000), False)
    s.call("media.pad.feedback_at", dict(slot=4, token=123, kind=1), True)
    s.call("media.pad.map", [], [])
    s.call("media.close", result=None)
    s.run(prefix=snapshot_methods)
