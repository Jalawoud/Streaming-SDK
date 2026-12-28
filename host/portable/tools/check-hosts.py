#!/usr/bin/env python3
"""Run the actual legacy and V2 host component tests against each identical image."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(command, variable, path, evidence):
    env = dict(os.environ)
    env.pop("GTEST_SHARD_INDEX", None)
    env.pop("GTEST_TOTAL_SHARDS", None)
    env[variable] = str(path)
    result = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=45, text=True)
    if result.returncode or not all(marker in result.stdout for marker in evidence):
        raise SystemExit(f"{path.name} failed {command[0]} ({result.returncode})\n{result.stdout}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--legacy", type=Path, required=True,
                        help="test_component_portable_session executable")
    parser.add_argument("--v2", type=Path, required=True,
                        help="streaming_core library test executable")
    parser.add_argument("--events", action="store_true",
                        help="require the example.session/1 phase readback in addition to input")
    parser.add_argument("--media", type=Path,
                        help="also load the same tests/media_plugin.c observer in both hosts")
    parser.add_argument("fixtures", type=Path, nargs="+", help="trusted controller fixture libraries")
    options = parser.parse_args()
    legacy = options.legacy.resolve(strict=True)
    v2 = options.v2.resolve(strict=True)
    for fixture in options.fixtures:
        path = fixture.resolve(strict=True)
        before = digest(path)
        key = "STREAMING_TEST_PORTABLE_PLUGIN"
        cases = ["PortableSession.SharedPlugin"]
        if options.events:
            cases.append("PortableSession.SharedPluginEvents")
        for case in cases:
            check([legacy, "--gtest_color=no", f"--gtest_filter={case}"], key, path,
                  [f"[       OK ] {case} "])
            if digest(path) != before:
                raise SystemExit("The legacy test changed the plugin")
        cases = ["portable_plugin_drives_moonlight_input"]
        if options.events:
            cases.append("portable_plugin_observes_moonlight_events")
        for case in cases:
            check([v2, "--ignored", "--test-threads=1", "--color=never", case], key, path,
                  [f"::{case} ... ok", "test result: ok. 1 passed"])
            if digest(path) != before:
                raise SystemExit("The V2 test changed the plugin")
        print(json.dumps({"fixture": path.name, "sha256": before, "legacy_input": True,
                          "legacy_phase_readback": options.events,
                          "v2_input": True, "v2_phase_readback": options.events}), flush=True)
    if options.media:
        path = options.media.resolve(strict=True)
        before = digest(path)
        key = "STREAMING_TEST_PORTABLE_MEDIA"
        case = "PortableSession.SharedMediaPlugin"
        check([legacy, "--gtest_color=no", f"--gtest_filter={case}"], key, path,
              [f"[       OK ] {case} "])
        if digest(path) != before:
            raise SystemExit("The legacy media test changed the plugin")
        case = "portable_media_preserves_packets_and_reports_granted_sources"
        # FFmpeg can write to stderr between the name and test result.
        check([v2, "--ignored", "--test-threads=1", "--color=never", case], key, path,
              [f"::{case} ...", "test result: ok. 1 passed"])
        if digest(path) != before:
            raise SystemExit("The V2 media test changed the plugin")
        print(json.dumps({"fixture": path.name, "sha256": before, "legacy_media": True,
                          "v2_media": True}), flush=True)


if __name__ == "__main__":
    main()
