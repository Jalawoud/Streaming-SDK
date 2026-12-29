"""Compare the player's standalone, no-device Rust model directly and in a User process."""
import hashlib
import json

from module_values import qualify, write_evidence
from run import ABI, HERE, WINDOWS
from build import cargo, link_worker


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    libs = cargo(ABI, "host-api", target)
    worker = target / ("runtime-model.exe" if WINDOWS else "runtime-model")
    link_worker(target, HERE / "runtime_model.rs", worker, libs, ["serde_json", "streaming_host_sdk"])
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def verify(result):
    assert set(result) == {"actions", "modes", "policies", "presentation"}
    assert result["policies"] == ["Automatic", "Software", "Hardware"]
    assert result["modes"] == [[1280, 720, 60, 921600], [1001, 701, 116, 701701],
                               [3840, 2160, 240, 8294400]]
    assert result["presentation"] == dict(
        plans=[["windowed", "borderless", True, True], ["fullscreen", "borderless", True, False],
               ["borderless", "borderless", False, True]],
        latency=[[1, [True, True, True, True]], [3, [False, False, True, False]]])
    assert result["actions"] == [["Launch", False], ["Resume", True], ["ResumePaired", True]]
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    return (f"modes=3 presentations=3 latency_states=8 decisions=3 decoder_policies=3 "
            f"model_sha256={signature}")


def checks(label):
    runtime = "rust.base/streaming_client_runtime::"
    video = runtime + "video::mode::"
    control = runtime + "control::snapshot::"
    assertions = [
        ("runtime_checks.rs#fn modes(", video, "Mode::parse Mode::pixels",
         "Three pixel counts matched. Four malformed or oversized modes failed before buffer allocation."),
        ("runtime_checks.rs#fn presentation(", video,
         "Presentation::parse Presentation::effective_window Ullm::parse Ullm::validate",
         "Three presentation modes and eight latency combinations matched. No window was created."),
        ("runtime_checks.rs#fn actions(", control,
         "Server::session_action SessionAction::is_resume",
         "In-memory snapshots selected launch, resume or paired resume. Four mismatched requests failed. No connection was made."),

        ("runtime_checks.rs#fn sample(", video, "DecoderPolicy::parse",
         "Three decoder preferences matched. An unknown preference failed. No decoder was loaded."),
        ("runtime_checks.rs#fn actions(", control, "Server::activity Server::require_idle",
         "Free, ambiguous and busy snapshots were distinguished. Only the free snapshot passed the idle requirement."),
    ]
    source = "Standalone player model. " if label == "model" else "Full playback crate. "
    return [(anchor, prefix, symbols, source + effect) for anchor, prefix, symbols, effect in assertions]


def evidence(path):
    write_evidence(path, "model", checks("model"))


if __name__ == "__main__":
    qualify("model", __doc__, build, verify, evidence)
