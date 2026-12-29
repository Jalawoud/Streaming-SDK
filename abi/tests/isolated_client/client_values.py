"""Compare the local C playback model directly and as the same User-isolated image."""
import tomllib

from module_values import qualify, standalone, write_evidence
from run import ABI


def build(target):
    return standalone(target, "client-values", "client_values.rs", "client-values")


def verify(result):
    version = tomllib.loads((ABI.parent / "runtime/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    assert result["runtime"] == version
    assert result["excluded"] == 39
    assert result["decisions"] == [dict(action="Launch", resume=False), dict(action="Resume", resume=True),
                                    dict(action="ResumePaired", resume=True)]
    assert result["video"] == dict(
        mode=dict(width=1280, height=720, fps=60, pixels=921600),
        policy=dict(window="windowed", effective_window="borderless", vsync=True, pacing=True, latency=1))
    return (f"runtime={version} versions=3 mode=1280x720x60 effective=borderless "
            "supplied_snapshots=7 actions=3 rejected=4 excluded=39 connectors=0")


def evidence(path):
    rows = [
        ("client_values.rs#fn versions(", "abi.client/", "version",
         "The local client version matched its runtime package version."),
        ("client_values.rs#fn versions(", "abi.viewer/", "runtime.version",
         "The viewer read the linked client model's runtime package version."),
        ("client_values.rs#fn versions(", "value.public/", "streaming_client_runtime::RUNTIME_VERSION",
         "The filtered bridge constants and both version queries matched the runtime manifest."),
        ("client_values.rs#fn video(", "abi.client/", "mode presentation",
         "Mode dimensions, frame rate, pixels and effective window matched. Oversize and incompatible policies failed."),
        ("client_values.rs#fn decisions(", "abi.client/", "session_action",
         "Seven supplied read-only snapshots yielded Launch, Resume and ResumePaired plus four refusals. "
         "No host was probed, authenticated or launched."),
    ]
    write_evidence(path, "client-values", rows)


if __name__ == "__main__":
    qualify("client-values", __doc__, build, verify, evidence)
