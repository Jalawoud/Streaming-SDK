"""Offscreen SDK User tests on Linux and native Windows GNU builds."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


def build():
    command = ["cargo", "test", "--manifest-path", "runtime/Cargo.toml", "--locked",
               "--lib", "--no-run", "--message-format=json-render-diagnostics"]
    outputs = {}
    test = None
    for line in subprocess.check_output(command).splitlines():
        record = json.loads(line)
        if record["reason"] == "build-script-executed":
            outputs[record["package_id"]] = Path(record["out_dir"])
        if (record["reason"] == "compiler-artifact" and record["executable"]
                and record["target"]["name"] == "streaming_client_runtime"):
            test = record
    if not test:
        sys.exit("Missing the SDK client runtime test harness")
    return test["executable"], outputs[test["package_id"]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--software", action="store_true", help="require Mesa software or WARP")
    parser.add_argument("--legacy", action="store_true", help="also measure the Linux Warm effect")
    parser.add_argument("--callbacks", action="store_true",
                        help="also test independent history, layer and source callbacks plus stock policies")
    parser.add_argument("--decode", action="store_true",
                        help="also run the Windows decoder and cooperative sampling example")
    args = parser.parse_args()
    if args.decode and sys.platform != "win32":
        parser.error("--decode requires Windows. For Linux use test-decoder-policy.py --effects.")
    os.chdir(Path(__file__).resolve().parents[3])
    env = os.environ.copy()
    env.pop("STREAMING_CORE_SANDBOX", None)
    if args.software:
        env.pop("STREAMING_REQUIRE_HARDWARE", None)
        env["STREAMING_REQUIRE_SOFTWARE"] = "1"
    else:
        env.pop("STREAMING_REQUIRE_SOFTWARE", None)
        env["STREAMING_REQUIRE_HARDWARE"] = "1"
    executable, out = build()
    required = {"isolated_effect_plan_cross_session", "isolated_effect_plan_validation",
                "isolated_effect_plan_cooperation"}
    filters = ["isolated_effect_plan"]
    if sys.platform == "linux":
        required |= {"isolated_effect_plans", "isolated_effect_plan_vulkan",
                     "isolated_effect_plan_colour_and_failure",
                     "isolated_effect_plan_does_not_open_an_unused_source"}
        env.update(SDL_VIDEODRIVER="offscreen", EGL_PLATFORM="surfaceless")
        if args.software:
            env["LIBGL_ALWAYS_SOFTWARE"] = "1"
            env.setdefault("__EGL_VENDOR_LIBRARY_FILENAMES",
                           "/usr/share/glvnd/egl_vendor.d/50_mesa.json")
            env.setdefault("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        pyro = out / "pyrowave"
        if not (pyro / "Makefile").is_file():
            sys.exit("The combined checks need a native, bundled PyroWave build")
        subprocess.run(["make", "-C", pyro, "test_present"], check=True)
        for case in ("effects", "plugins", "planar"):
            subprocess.run([pyro / "test_present", case], check=True, env=env)
        if args.legacy:
            filters.append("isolated_legacy_draw_cost")
            required.add(filters[-1])
    elif sys.platform == "win32":
        required.add("isolated_effect_plans_windows")
        if args.decode:
            filters.append("isolated_d3d11_migration")
            required.add(filters[-1])
    else:
        sys.exit("SDK User checks require Linux or Windows")
    if args.callbacks:
        extra = ["isolated_source_formats", "sdk_video_worker_matches_native"]
        if sys.platform == "linux":
            extra.extend(["isolated_gl_picture_history_and_layers", "isolated_vulkan_pq_halves",
                          "isolated_draw_profile_limits", "isolated_draw_profile_pixels"])
        else:
            extra.append("isolated_d3d11_callback_history")
        filters.extend(extra)
        required.update(extra)
    listing = subprocess.check_output([executable, "--ignored", "--list"], text=True, env=env)
    missing = sorted(t for t in required if f"::{t}: test" not in listing)
    if missing:
        sys.exit(f"Missing required tests {missing}")
    subprocess.run([executable, *filters, "--ignored", "--nocapture", "--test-threads=1"],
                   check=True, env=env)


if __name__ == "__main__":
    main()
