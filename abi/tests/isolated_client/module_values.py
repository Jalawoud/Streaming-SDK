"""Compare host module Rust projections in a direct and a User process."""
import argparse
import csv
from functools import partial
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from run import ABI, HERE, SDK, WINDOWS, check_imports, compare, digest
from build import cargo, link_worker


def standalone(target, feature, source, worker):
    """A separate host supervisor and a worker with just one opt-in ABI profile."""
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    host = cargo(ABI, "host-api", target)
    libraries = cargo(ABI, feature, target / feature)
    libraries.update(cargo(ABI / "bindings/rust", "embedded", target / feature))
    # Cargo may store each dependency in its own directory. Include the
    # grant reader's search paths without substituting the supervisor ABI.
    libraries.update({f"owner:{name}": files for name, files in host.items()})
    libraries["streaming_host_sdk"] = host["streaming_host_sdk"]
    image = target / (worker + ".exe" if WINDOWS else worker + "-worker")
    link_worker(target, HERE / source, image, libraries,
                ["streaming_abi", "streaming_sdk", "streaming_host_sdk", "serde_json"])
    owner, = [f for f in host["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), image


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    # Windows module crates also contain provider implementations. Have the
    # compiler discard their unused desktop calls before linking. As on a
    # system without FFmpeg headers, leave the optional C bindings out.
    options = dict(LIBAVCODEC_NO_PKG_CONFIG="1") if WINDOWS else {}
    libs = cargo(ABI, "host-api,host-values", target, env=options, lto=WINDOWS)
    worker = target / ("module-values.exe" if WINDOWS else "module-values")
    crates = [
        "serde_json", "streaming_host_sdk", "streaming_input",
        "streaming_host_device_output", "streaming_host_input_devices",
        "streaming_host_display_engine", "streaming_host_virtual_screen",
        "streaming_host_encode",
    ]
    if not WINDOWS:
        crates.append("streaming_host_encode_pyrowave")
    link_worker(target, HERE / "module_values.rs", worker, libs, crates, lto=WINDOWS)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def verify(result):
    output = result["output"]
    assert output["desktop"] == [[0, 1, 65, 0, 0], [1, 0, 3, 0, 0],
                                 [2, 0, 0, 5, -3], [3, 0, 0, -1, 2]]
    assert output["phases"] == [False, False, True, False, True, False, True, True]
    if WINDOWS:
        assert output["mouse"] == [5, 10, 0]
        assert output["stroke"] == output["release"] == [0, 0, 3]
    else:
        assert output["mouse"] == [[3, 0, 5], [3, 1, 10]]
        for key, down in [("stroke", 1), ("release", 0)]:
            assert output[key] == [
                [1, 330, down], [1, 320, down], [1, 321, 0], [1, 331, down], [1, 332, 0], [1, 329, 0],
                [3, 0, 27], [3, 1, 45], [3, 24, 1024 * down], [3, 25, 0], [3, 26, -45], [3, 27, 0],
            ]
    assert result["devices"] == dict(
        movement=[-1, 8], buttons=4105, hat=[1, -1],
        families=["XboxSeries", "DualSense", "SwitchPro", "Steam", "DualSense"],
        models=["XboxOne", "DualShock4", "SwitchPro", "DualSense"])
    assert result["display"] == [
        dict(title="Virtual Screen management", defaults=dict(manage=True, exclusive=True)),
        dict(title="Virtual Screen capture", defaults=dict(card=-1, connector=1)),
    ]
    dimensions = [] if WINDOWS else [True, False, False, False, True]
    assert result["codecs"] == dict(framed=[True, False, True, False], scale=dimensions)
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    pointer = "pointer_records=3" if WINDOWS else "pointer_events=26"
    return (f"desktop_records=4 {pointer} profiles=9 schemas=2 av1=4 "
            f"dmabuf_dimensions={len(dimensions)} receipt_sha256={signature}")


def evidence(path):
    assertions = [
        ("output", "device_output", """
            abi::Pointer::convert abi::Request::contact abi::Request::mouse contact::Phase::ends
            contact::Sample::tilt_axes desktop::Event::button desktop::Event::key
            desktop::Event::motion desktop::Event::wheel platform::convert
         """, "The bundled pointer converter and raw conversion agreed on mouse and pen projections. "
              "Four desktop records and eight contact phases matched exactly. No events were sent."),
        ("devices", "input_devices", """
            decode dualsense_usb::accepts_sensor_command snapshot::Snapshot::hat snapshot::Snapshot::updated
            usbip::reports::GamepadProfile::from_family usbip::reports::GamepadProfile::from_sdl
         """, "Synthetic movement, button state, hat, HID sensor validation and nine controller "
              "profile selections matched. No device was opened."),
        ("display", "display_engine", "schema",
         "The management schema exposed the expected two enabled settings. No display changed."),
        ("display", "virtual_screen", "settings::schema",
         "The capture schema exposed automatic card and connector one. No display changed."),
        ("codecs", "encode", "bitstream::av1_access_unit_is_framed",
         "Four synthetic AV1 inputs distinguished keyframe header requirements and truncation."),
    ]
    if not WINDOWS:
        assertions.extend([
            ("output", "device_output", "platform::Response::events",
             "The 26 Linux mouse and pen events matched without opening a device."),
            ("codecs", "encode_pyrowave", "PyroWaveProvider::supports_dmabuf_size",
             "Equal and scaled dimensions passed. Aspect mismatch, empty and upscaled sizes failed. No buffer was imported."),
        ])
    rows = ((f"module_values.rs#fn {function}(", f"rust.base/streaming_host_{crate}::", symbols, effect)
            for function, crate, symbols, effect in assertions)
    write_evidence(path, "modules", rows)


def write_evidence(path, label, rows):
    operations = set()
    with path.open("w", encoding="utf-8", newline="") as stream:
        out = csv.writer(stream, delimiter="\t", lineterminator="\n")
        out.writerow(("operation", "mode", "test", "marker", "effect", "outcome"))
        for source, prefix, symbols, effect in rows:
            filename, token = source.split("#")
            assert token in (HERE / filename).read_text(encoding="utf-8")
            anchor = "abi/tests/isolated_client/" + source
            for symbol in symbols.split():
                key = prefix + symbol
                assert key not in operations, key
                operations.add(key)
                for mode, method in (("t", "trusted"), ("w", "isolated")):
                    out.writerow((key, mode, anchor, f"{method} {label} ok", effect, "verified"))
    print(label, "evidence", "operations=" + str(len(operations)), flush=True)


def check_runtime(worker):
    if WINDOWS:
        check_imports(worker)
        return
    dynamic = subprocess.check_output(["readelf", "-d", worker], text=True,
                                      env={**os.environ, "LC_ALL": "C"})
    imports = set(re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", dynamic))
    assert "libc.so.6" in imports
    # The Linux sandbox mounts only these platform runtimes.
    allowed = {"libstdc++.so.6", "libgcc_s.so.1", "libm.so.6", "libc.so.6",
               "libdl.so.2", "libpthread.so.0", "librt.so.1",
               "ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1"}
    assert not imports - allowed, sorted(imports - allowed)
    print("worker imports", *sorted(imports), flush=True)


def qualify(label, description, build, verify, evidence, *, reference=None):
    if not __debug__ or sys.platform not in {"linux", "win32"}:
        raise RuntimeError("Linux and Windows qualification requires Python assertions")
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--build-only", action="store_true")
    parser.add_argument("--owner", type=Path)
    parser.add_argument("--worker", type=Path)
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    if args.target_dir and not (args.owner or args.worker):
        owner, worker = build(args.target_dir)
    elif args.owner and args.worker and not (args.target_dir or args.build_only):
        owner, worker = args.owner.resolve(), args.worker.resolve()
    else:
        parser.error("use --target-dir DIR [--build-only] or --owner SDK --worker EXE")
    check_runtime(worker)
    sha = digest(worker)
    print(label, "fixture", sys.platform, "worker_sha256=" + sha, "owner_sha256=" + digest(owner), flush=True)
    if not args.build_only:
        sdk = SDK(owner)
        check = partial(verify, expected=reference(sdk)) if reference else verify
        compare(sdk, worker, sha, "H", label, check)
        if args.evidence:
            evidence(args.evidence)


if __name__ == "__main__":
    qualify("modules", __doc__, build, verify, evidence)
