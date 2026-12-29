"""Run the same V2 filter and exact planar picture in every peer consumer."""
from pathlib import Path


def native_layers(Scenario):
    private = Path.cwd() / "layer-data"
    private.mkdir(exist_ok=True)
    config = dict(id="org.example.layers", version="1.0.0",
                  bundled_plugins=str(Path("layer-package").resolve()))
    s = Scenario("native", dict(config, private_data=str(private)))
    s.peer("native.authorize", dict(config, contract="video-filter/1"), True)
    s.call("media.open", dict(contract="video-filter/1", width=2, height=2, format=1, fps=60), 1)
    s.call("media.layer.capabilities", 0, dict(viewport=True, schedule=True, extra=True,
                                               submitted=True, redraw=False))
    s.call("media.metadata", dict(tags=[42, 0, 0, 0]), None)
    pixels = b"\0\0\0\0\n\xff"
    picture = b"\x2b" + pixels[1:]
    s.call("media.filter", pixels, picture)
    s.call("media.layer.viewport", 0, [0.0, 0.0, 0.5, 1.0, 0.0, 0.0, 1.0, 1.0])
    s.call("media.layer.redraw", [0, 1], False)
    s.call("media.layer.submitted", [0, False, True], None)
    offer = b'{"index":0,"accepted_us":100,"interval_us":80}\n' + picture
    s.call("media.layer.schedule", offer, [20, 60])
    for index, now in enumerate((120, 160)):
        proposal = bytes([44 + index, 0, now, 42, 10, 255])
        s.call("media.layer.extra", [0, index, now], proposal)
        s.call("media.layer.submitted", [0, True, index == 1], None)
    # The fixture encodes the preceding submission outcomes in base four.
    s.call("media.filter", pixels, bytes([43, 27, 0, 0, 10, 255]))
    s.call("media.layer.discard", result=None)
    s.call("media.close", result=None)
    s.run(prefix="media.layer.")

    # A plan-only provider can open without any named GPU resource.
    config = dict(id="org.example.plan", version="1.0.0",
                  bundled_plugins=str(Path("plan-package").resolve()))
    s = Scenario("native", dict(config, private_data=str(private)))
    s.peer("native.authorize", dict(config, contract="video-draw/1"), True)
    s.call("media.open", dict(contract="video-draw/1", width=64, height=32, format=1, fps=60), 1)
    s.call("media.effect_plan", 0, dict(scale=1, deband=8, dither=2))
    s.call("media.apply_setting", [0, "deband", 0], True)
    s.call("media.effect_plan", 0, dict(scale=1, deband=0, dither=2))
    s.call("media.close", result=None)
    s.peer("native.authorize", dict(config, contract="video-decode/1"), True)
    s.call("media.open", dict(contract="video-decode/1", width=1280, height=720, format=1, fps=60), 1)
    s.call("media.decoder_plan", [0, 3], 1)
    s.call("media.decoder_plan", [0, 2], 2)
    s.call("media.close", result=None)
    s.run(subset=True)
