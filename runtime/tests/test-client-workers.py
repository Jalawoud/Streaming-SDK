"""Compare observable client operations in trusted and isolated workers on Linux or Windows GNU."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys


TESTS = Path(__file__).resolve().parent
CASES = (
    "isolated_connected_provider",
    "isolated_legacy_decoder_class",
    "isolated_pacing_adjustment",
    "isolated_pacing_callbacks",
    "isolated_rgba_layout",
    "isolated_rgba_target",
    "isolated_source_formats",
    "isolated_stock_close",
    "isolated_stock_desktop",
    "isolated_stock_media",
    "isolated_stock_pacing",
    "isolated_stock_policies",
    "isolated_stock_repair",
    "isolated_viewer_cooperative_input",
    "isolated_viewer_frame_exchange",
    "isolated_viewer_menu_and_meter_same_binary",
    "isolated_viewer_menu_pair",
    "isolated_viewer_monochrome",
    "isolated_viewer_named_surfaces",
    "isolated_viewer_navigation_pair",
    "isolated_viewer_picture",
    "isolated_viewer_separate_frame_grants",
    "isolated_viewer_stream_controls",
    "sdk_host_activity_matches_native",
    "sdk_host_commands_match_native",
    "sdk_input_worker_matches_native",
    "sdk_stream_worker_matches_native",
    "sdk_submit_graph_worker_matches_native",
    "sdk_video_worker_matches_native",
    "shared_worker_matches_native",
)


def suite(names, env):
    # A Rust test filter succeeds even when zero tests match. Count named
    # passes so a cfg change or rename cannot silently skip a worker.
    result = subprocess.run(
        ["cargo", "test", "--locked", "--manifest-path", str(TESTS.parent / "Cargo.toml"),
         "--lib", "--", *names, "--ignored", "--test-threads=1"],
        cwd=TESTS.parents[1], env=env, text=True, stdout=subprocess.PIPE, timeout=1500)
    print(result.stdout, flush=True)
    result.check_returncode()
    passed = re.findall(r"^test (?:\w+::)*(\w+) \.\.\. ok$", result.stdout, re.MULTILINE)
    if sorted(passed) != sorted(names):
        raise RuntimeError(f"unexpected passing worker tests {passed!r}, expected {names!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    args = parser.parse_args()
    if not __debug__ or not args.player.is_file():
        parser.error("provide a built client and enable Python assertions")
    player = args.player.resolve()
    env = dict(os.environ, SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    env.pop("STREAMING_CORE_SANDBOX", None)
    env.pop("STREAMING_MODULES", None)
    suite(CASES, env)
    # Preserve the SDL focus, topology and driver selection of each fixture.
    suite(["isolated_focused_delivery", "isolated_provider_callbacks"], env)
    suite(["isolated_snapshot_optional_controller_hooks"], env)
    suite(["isolated_snapshot_standard_controller_hook"], env)
    suite(["isolated_snapshot_mapping_native_parity_and_generation_cutoff"], env)
    suite(["isolated_snapshot_async_scope_revocation_and_worker_recovery"], env)
    suite(["isolated_legacy_controller_output_and_payload"], dict(env, SDL_JOYSTICK_HIDAPI="0"))
    suite(["isolated_local_filter_lifetime"], env)
    suite(["isolated_viewer_audio"], env)
    suite(["isolated_pcm_device"], env)
    suite(["isolated_pilot_same_binary"], env)
    for script, flags in [
        ("test-local-worker.py", []),
        ("test-isolated-providers.py", ["--headless", "--bindings", "--rgba"]),
    ]:
        subprocess.run([sys.executable, "-B", TESTS / script, player, *flags],
                       env=env, check=True, timeout=300)


if __name__ == "__main__":
    main()
