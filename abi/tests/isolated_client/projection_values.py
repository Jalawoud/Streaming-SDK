"""Compare 18 inert C ABI operations inside a Linux worker and the same binary directly."""
import hashlib
import json
import sys

from module_values import qualify, write_evidence
from run import HERE, WINDOWS, build_worker


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    worker = target / "projection-values"
    # Exercise the existing fallback builds for machines without FFmpeg and
    # EGL development packages. Limit the choice to this disposable test build.
    options = dict(LIBAVCODEC_NO_PKG_CONFIG="1", EGL_NO_PKG_CONFIG="1")
    libs = build_worker(target, HERE / "projection_full.rs", worker, features="host-modules", env=options)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == ".so"]
    return owner.resolve(), worker


def verify(result):
    output = result["output"]
    request = dict.fromkeys("buttons eraser kind major minor phase pressure primary primary_x primary_y "
                            "rotation slot tilt touching tracking".split(), 0)
    request.update(bounds=[0, 0, 65536, 65536] if WINDOWS else [0, 0, 1920, 1080], x=5, y=10)
    assert output["request"] == request
    if WINDOWS:
        assert output["events"] == dict(kind="mouse", point=[5, 10])
    else:
        assert output["events"] == [dict(kind=3, code=0, value=5), dict(kind=3, code=1, value=10)]
    assert output["wheel"] == dict(code=0, down=0, kind=3, x=-1, y=2)
    assert output["phases"] == [False, True] and output["tilt"] == [-45, 0]
    devices = result["devices"]
    assert devices["movement"] == dict(event=dict(PointerMove=dict(dx=-1, dy=8)), packet="event")
    assert devices["family"] == devices["model"] == "DualSense"
    assert devices["sensor"] == [True, False]
    descriptor = bytes(devices["descriptor"])
    assert hashlib.sha256(descriptor).hexdigest() == "73153bb145cf0e6c87bcbabb2fb30cc289470e495bb5e962a65397c710e3df18"
    assert devices["buttons"] == [[4096, 304], [8192, 305], [16384, 307], [32768, 308], [256, 310],
                                  [512, 311], [32, 314], [16, 315], [1024, 316], [64, 317], [128, 318]]
    assert devices["snapshot"] == dict(buttons=4105, lt=0, rt=0, x=0, y=0, rx=0, ry=0)
    assert devices["hat"] == [1, -1]
    assert result["display"] == [
        dict(title="Virtual Screen management", defaults=dict(manage=True, exclusive=True)),
        dict(title="Virtual Screen capture", defaults=dict(card=-1, connector=1)),
    ]
    dimensions = [] if WINDOWS else [True, False, False, False, True]
    assert result["codecs"] == dict(framed=[True, False, True, False], scale=dimensions)
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    pointer = "pointer_records=1" if WINDOWS else "pointer_events=2"
    return (f"abi_methods={17 if WINDOWS else 18} {pointer} buttons=11 descriptor={len(descriptor)} "
            f"schemas=2 av1=4 dmabuf_dimensions={len(dimensions)} receipt_sha256={signature}")


def evidence(path, label="projections"):
    cases = [
        ("output", "desktop.event phase.ends pointer.bundled pointer.convert pointer.request sample.tilt_axes",
         "The default and bundled mouse converters agreed. Wheel, phase and tilt values matched. No input was sent."),
        ("devices", "decode profile.from_family profile.from_sdl report.accepts_sensor_command "
                    "report.descriptor snapshot.buttons snapshot.hat snapshot.updated",
         "Synthetic movement, two profiles, a descriptor digest, sensor validation, 11 mappings, buttons and hat matched. No device opened."),
        ("display", "schema capture.schema",
         "Management and capture schemas returned two default fields each. No display or capture was requested."),
        ("codecs", "av1_access_unit_is_framed",
         "Four AV1 framing cases matched. No buffers, encoder or driver were used."),
    ]
    if not WINDOWS:
        cases.append(("codecs", "pyrowave.supports_dmabuf_size",
                      "Five scaling comparisons matched. No buffers, encoder or driver were used."))
    rows = ((f"projection_values.rs#fn {domain}(", f"abi.{domain}/", names, effect)
            for domain, names, effect in cases)
    write_evidence(path, label, rows)


if __name__ == "__main__":
    if sys.platform != "linux":
        raise SystemExit("The host-modules projection case requires Linux.")
    qualify("projections", __doc__, build, verify, evidence)
