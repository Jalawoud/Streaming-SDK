"""Compare private playback value operations from the real client runtime."""
import tomllib

import runtime_model
from module_values import qualify, write_evidence
from run import ABI, HERE, WINDOWS
from build import cargo, link_worker


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    # Keep the full client crate, excluding the optional Linux PyroWave
    # codec. Neither the native session nor the ABI player is initialized.
    options = dict(CARGO_TARGET_DIR=str(target))
    if not WINDOWS:
        options["STREAMING_PYRO_LIB_DIR"] = ""
    libs = cargo(ABI, "client,host-api", target, env=options, lto=True)
    worker = target / ("runtime-values.exe" if WINDOWS else "runtime-values")
    crates = ["serde_json", "streaming_host_sdk", "streaming_client_runtime"]
    link_worker(target, HERE / "runtime_values.rs", worker, libs, crates, lto=True)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def verify(result):
    runtime = tomllib.loads((ABI.parent / "runtime/Cargo.toml").read_text(encoding="utf-8"))
    assert result["version"] == runtime["package"]["version"]
    model = {key: value for key, value in result.items() if key != "version"}
    return f"runtime_version={result['version']} " + runtime_model.verify(model)


def evidence(path):
    write_evidence(path, "runtime", [
        ("runtime_values.rs#fn main(", "value.public/streaming_client_runtime::", "RUNTIME_VERSION",
         "The actual playback crate version matched the SDK runtime manifest."),
        *runtime_model.checks("runtime"),
    ])


if __name__ == "__main__":
    qualify("runtime", __doc__, build, verify, evidence)
