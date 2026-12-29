"""Compare a direct reference with the same reviewed stream_limits executable.

Use only the freshly built example. This harness creates its whole review,
operator profile and input. It never approves a real installation or game.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

PREPARE = Path(__file__).resolve().parents[2] / "groups/examples/prepare_library_view.py"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def queue_test():
    runtime = Path(__file__).resolve().parents[1] / "Cargo.toml"
    built = subprocess.check_output(
        ["cargo", "test", "--locked", "--manifest-path", runtime, "--lib", "--no-run",
         "--message-format=json-render-diagnostics"], text=True, timeout=1500)
    tests = [row["executable"] for row in map(json.loads, built.splitlines())
             if row["reason"] == "compiler-artifact" and row["profile"]["test"]
             and row["target"]["name"] == "streaming_client_runtime" and row.get("executable")]
    assert len(tests) == 1
    return tests[0]


def test(root, player, worker, queue):
    env = dict(os.environ, SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    for key in ("STREAMING_MODULES", "STREAMING_CORE_SANDBOX"):
        env.pop(key, None)
    for key in ("HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP",
                "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
        env[key] = str(root)
    for subdir in ("Local", "Roaming"):
        (root / "AppData" / subdir).mkdir(parents=True)
    stage = root / "projection"
    subprocess.run([sys.executable, "-B", PREPARE, "--limits", worker, stage],
                   cwd=root, env=env, check=True, timeout=30, stdout=subprocess.DEVNULL)
    review = stage / "review.json"
    image = stage / "stream-limits.worker"
    assert digest(image) == digest(worker)

    def run(*args, decline=False):
        process = subprocess.run([player, "plugins", "peers-v1", *args], cwd=root, env=env,
                                 capture_output=True, text=True, timeout=30, stdin=subprocess.DEVNULL)
        if decline:
            assert process.returncode and '"confirmation"' not in process.stdout, process
            return process.stderr
        assert process.returncode == 0, process
        return json.loads(process.stdout)

    info = run("inspect", review)
    receipt = info["receipt"]
    assert len(receipt) == 64 and len(info["processes"]) == 1
    print("application", info["application"], digest(player), "worker", digest(worker), flush=True)
    command = ("limits", review, receipt)
    for axes, rate, step, want, horizon in [
        ("transport", 30000, 500, 23500, 3000),
        ("pacing", 30000, 500, 30000, 20000),
        ("both", 30000, 5000, 20000, 20000),
        ("both", 8000, 500, 8000, 20000),
    ]:
        direct = json.loads(subprocess.check_output([worker, "--reference", axes], cwd=root, env=env,
                                                     timeout=10))
        result = run(*command, axes, "preview", str(rate), str(step), "3000")
        assert result["proposed"] == direct
        assert set(direct) == ({"kbps"} if axes == "transport" else
                               {"horizon_us"} if axes == "pacing" else {"kbps", "horizon_us"})
        assert result["effective_kbps"] == want and result["effective_horizon_us"] == horizon, result
        print("PASS same executable", axes, rate, step, result["confirmation"], want, horizon)
        if axes == "pacing" and queue:
            assert result["confirmation"] == "Pacing,kbps=-,horizon_us=0..25000@20000"
            fixture = dict(env, LIMITS_TEST_APPLICATION=info["application"], LIMITS_TEST_PATH=str(review),
                           LIMITS_TEST_RECEIPT=receipt, LIMITS_TEST_CONFIRMATION=result["confirmation"])
            output = subprocess.check_output(
                [queue, "isolated_limits_select_queued_picture", "--ignored", "--nocapture",
                 "--test-threads=1"], env=fixture, cwd=root, text=True, timeout=45)
            assert "PASS reviewed 20000 us" in output and "1 passed" in output, output
            print(output)
    second = root / "pacing"
    subprocess.run([sys.executable, "-B", PREPARE, "--limits", worker, second],
                   cwd=root, env=env, check=True, timeout=30, stdout=subprocess.DEVNULL)
    other = second / "review.json"
    other_receipt = run("inspect", other)["receipt"]
    assert receipt != other_receipt
    pair = (*command, "transport", "and", other, other_receipt, "pacing")
    preview_pair = ("preview", "30000", "500", "3000")
    combined = run(*pair, *preview_pair)
    assert [set(p) for p in combined["proposed"]] == [{"kbps"}, {"horizon_us"}]
    assert combined["effective_kbps"] == 23500 and combined["effective_horizon_us"] == 20000
    single = run(*command, "transport", *preview_pair)
    pacing = run("limits", other, other_receipt, "pacing", *preview_pair)
    assert combined["confirmation"] == single["confirmation"] + "+" + pacing["confirmation"]
    error = run(*pair, "stream", single["confirmation"], "invalid", "0", decline=True)
    assert "stream constraints changed or were not confirmed" in error, error
    run(*command, "transport", "and", other, receipt, "pacing", *preview_pair, decline=True)
    run(*command, "transport", *(("and", review, receipt, "pacing") * 8), *preview_pair, decline=True)
    print("PASS independent transport and pacing deployments, omitted approval, swapped receipt, worker cap")
    preview = ("transport", "preview", "30000", "500", "0")
    run("limits", review, "0" * 64, *preview, decline=True)
    for bad in [("file", "30000", "500", "0"), ("pacing", "30001", "500", "0"),
                ("both", "30000", "1", "0"), ("pacing", "30000", "500", "25001")]:
        run(*command, bad[0], "preview", *bad[1:], decline=True)
    # A mismatched approval must terminate before the host can be selected.
    error = run(*command, "transport", "stream", result["confirmation"], "invalid", "0", decline=True)
    assert "stream constraints changed or were not confirmed" in error, error
    review.write_bytes(review.read_bytes() + b"\n")
    run(*command, *preview, decline=True)
    new = run("inspect", review)
    assert new["receipt"] != receipt
    image.write_bytes(b"changed fixture")
    run("limits", review, new["receipt"], *preview, decline=True)
    print("PASS wrong axes, malformed limits, stale receipt, replaced binary and different confirmation")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("--queue", action="store_true", help="also exercise the playback queue in a test process")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Python assertions must be enabled")
    with tempfile.TemporaryDirectory(prefix="limits-") as tmp:
        test(Path(tmp).resolve(), args.player.resolve(strict=True), args.worker.resolve(strict=True),
             queue_test() if args.queue else None)


if __name__ == "__main__":
    main()
