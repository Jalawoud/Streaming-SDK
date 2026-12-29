"""Check private host provider metadata and log parsing against the trusted C ABI."""
import hashlib
import json

from module_values import qualify, write_evidence
from run import ABI, HERE, WINDOWS
from build import cargo, link_worker
from streaming_sdk import SDKError, Status
from verify import NATIVE_HOST, symbols as inventory


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    features = "host-managers,host-values"
    libs = cargo(ABI, features, target, env=dict(LIBAVCODEC_NO_PKG_CONFIG="1"), lto=True)
    worker = target / ("provider-values.exe" if WINDOWS else "provider-values")
    crates = [
        "serde_json", "streaming_host_sdk", "streaming_updates", "streaming_redirection",
        "streaming_host_device_output", "streaming_host_input_devices", "streaming_host_plugins",
        "streaming_host_display_engine", "streaming_host_virtual_screen", "streaming_host_encode_pyrowave",
    ]
    if WINDOWS:
        crates.append("streaming_host_encode")
    link_worker(target, HERE / "provider_values.rs", worker, libs, crates, lto=True)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def symbols():
    groups = {
        "desktop_clipboard": "ID READ WRITE TEXT_LIMIT",
        "device_output": "POINTER desktop::DESKTOP",
        "display_engine": "MODULE_ID",
        "virtual_screen": "settings::MODULE_ID",
        "encode_pyrowave": "PyroWaveProvider::CANDIDATE",
        "input_devices": "SECOND_TOUCHPAD dualsense_usb::DESCRIPTOR snapshot::BUTTONS",
        "plugins": "module::manifest::MAX_MANIFEST_BYTES updates::BUNDLE_ID updates::MAX_RELEASE",
    }
    for module, keys in groups.items():
        for key in keys.split():
            yield "public", f"streaming_host_{module}::{key}"
    if WINDOWS:
        yield "windows", "streaming_host_device_output::VHF"
        yield "windows", "streaming_host_encode::amf::ID"
    else:
        yield "public", "streaming_host_encode_pyrowave::PyroWaveProvider::PREPARE_RTX_HDR"
        yield "public", "streaming_host_plugins::observers::MAX_CONFIG"


def owner_values(sdk):
    with sdk.open("bridge") as bridge:
        values = json.loads(bridge.call("constants", b"streaming_host_"))
    keys = {key for _, key in symbols()}
    required = {key for key in inventory(values, False) if key.startswith(NATIVE_HOST)}
    assert keys == required, (required - keys, keys - required)
    assert len(keys) == 17 and keys <= values.keys()
    metadata = {key: values[key] for key in keys}
    assert metadata["streaming_host_desktop_clipboard::TEXT_LIMIT"] == 1 << 20
    assert metadata["streaming_host_plugins::module::manifest::MAX_MANIFEST_BYTES"] == 16384
    assert metadata["streaming_host_plugins::updates::MAX_RELEASE"] == 4096
    assert metadata["streaming_host_input_devices::SECOND_TOUCHPAD"] == 1 << 31
    descriptor = bytes(metadata["streaming_host_input_devices::dualsense_usb::DESCRIPTOR"])
    assert hashlib.sha256(descriptor).hexdigest() == "73153bb145cf0e6c87bcbabb2fb30cc289470e495bb5e962a65397c710e3df18"
    for name, contract in [("POINTER", "pointer-output/1"), ("desktop::DESKTOP", "desktop-input/1")]:
        module = metadata["streaming_host_device_output::" + name]
        assert module["contract"] == contract and module["limit"] == 16 << 20
        assert module["target"] and module["bundled"]
    if WINDOWS:
        assert metadata["streaming_host_device_output::VHF"]["contract"] == "vhf-port/1"
        assert metadata["streaming_host_encode::amf::ID"] == "amdvce_experimental"
    else:
        assert metadata["streaming_host_plugins::observers::MAX_CONFIG"] == 256 << 10
        assert metadata["streaming_host_encode_pyrowave::PyroWaveProvider::PREPARE_RTX_HDR"] == "pyrowave_prepare_rtx_hdr"
    probes = ["trace", "DEBUG", 2, "warning", "4", "fatal", "off", 7, "bad", False]
    parsed = []
    with sdk.open("logs", {}) as endpoint:
        for value in probes:
            try:
                parsed.append(endpoint.call_json("parse_log_level", value))
            except SDKError as error:
                assert error.code == Status.INVALID and str(error) == "invalid log severity"
                parsed.append(None)
    assert parsed == [0, 1, 2, 3, 4, 5, 6, None, None, None]
    return dict(metadata=metadata, levels=dict(probes=probes, parsed=parsed))


def verify(result, *, expected):
    actual = json.dumps(result, sort_keys=True)
    assert actual == json.dumps(expected, sort_keys=True)
    digest = hashlib.sha256(actual.encode()).hexdigest()
    return f"provider_constants=17 levels=10 receipt_sha256={digest}"


def evidence(path):
    rows = [
        ("provider_values.rs#fn constants(", "value." + profile + "/", key,
         "The compiled Rust metadata matched the corresponding trusted C ABI value. No provider was selected.")
        for profile, key in symbols()
    ]
    rows.append(("provider_values.rs#fn levels(", "rust.base/streaming_host_plugins::", "parse_log_level",
                 "Seven valid and three rejected levels matched the trusted parser. The worker opened no log writer."))
    write_evidence(path, "providers", rows)


if __name__ == "__main__":
    qualify("providers", __doc__, build, verify, evidence, reference=owner_values)
