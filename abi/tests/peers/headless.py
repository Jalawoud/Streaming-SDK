"""Run C, C++, Rust and Python against a single all-feature GNU ABI build."""
import argparse
from collections import Counter
from contextlib import chdir
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from headless_build import ABI, ABI_NAME, BINDINGS, DLL, SUITE, TARGET, WIN, consumers, fixtures
from headless_inventory import evidence, inventory


def digest(path):
    with path.open("rb") as source:
        return sha256(source.read()).hexdigest()


def settings(dirs):
    root = Path.cwd()
    home = root / "profile"
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("STREAMING_")}
    for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "XDG_DATA_HOME",
                "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TEMP", "TMPDIR", "TMP"):
        env[key] = str(home)
    env.update(STREAMING_ABI_LIBRARY=str(root / ABI_NAME), STREAMING_ABI_LIB_DIR=str(root),
               PYTHONPATH=str(BINDINGS / "python"), PYTHONNOUSERSITE="1", PYTHONUTF8="1",
               SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    if WIN:
        env["STREAMING_PEER_DLL_DIRS"] = os.pathsep.join(map(str, [root, *dirs]))
        env["PATH"] = env["STREAMING_PEER_DLL_DIRS"] + os.pathsep + env["PATH"]
    else:
        env["LD_LIBRARY_PATH"] = os.pathsep.join(filter(None, [str(root), env.get("LD_LIBRARY_PATH")]))
    return env


def verified_files():
    files = [*Path().glob(f"*{DLL}"), *Path().glob(f"*/*{DLL}"), *Path().glob("*/*.json"),
             *Path("player-modules").rglob(f"*{DLL}"), *Path("player-modules").rglob("state.json"),
             Path("table-sizes")]
    if len(list(Path("player-modules").rglob(f"*{DLL}"))) != 2:
        raise RuntimeError("Expected exactly two installed signed test modules")
    return {f.as_posix(): digest(f) for f in sorted(files)}


def methods(results):
    table = {key: Counter() for key in inventory()}
    for row in results.decode("utf-8").splitlines():
        domain, name, outcome = row.split("\t")
        assert outcome in {"ok", "error"}
        table[domain, name][outcome] += 1
    with Path("methods.tsv").open("w", encoding="utf-8", newline="") as output:
        print("domain", "method_or_prefix", "ok", "expected_error", sep="\t", file=output)
        for (domain, name), status in sorted(table.items()):
            print(domain, name, status["ok"], status["error"], sep="\t", file=output)
    return dict(calls=len(results.splitlines()), declared=len(table),
                covered=sum(bool(v) for v in table.values()),
                ok=sum(v["ok"] > 0 for v in table.values()),
                error=sum(v["error"] > 0 for v in table.values()),
                domains=len({d for (d, _), status in table.items() if status}))


def run(lib, dirs, out):
    expected = digest(lib / ABI_NAME)
    shutil.copyfile(lib / ABI_NAME, ABI_NAME)
    if WIN:
        shutil.copyfile(lib / "libstreaming_abi.dll.a", "libstreaming_abi.dll.a")
    fixtures()
    peers = consumers()
    env = settings(dirs)
    # Install fresh signed test releases in their own setup process. The
    # installer does not contribute to any binding's conformance records.
    subprocess.run([sys.executable, "-B", __file__, "--setup"], env=env, check=True)
    hashes = verified_files()
    assert hashes[ABI_NAME] == expected
    print(f"{TARGET} {ABI_NAME} SHA-256 {expected}", flush=True)
    Path("reports").mkdir()
    Path("details").mkdir()
    reference = None
    for name, command in peers.items():
        report = Path("reports", name + ".tsv").resolve()
        details = Path("details", name + ".tsv").resolve()
        child = dict(env, STREAMING_PEER_REPORT=str(report), STREAMING_PEER_DETAILS=str(details))
        print(f"Starting {name}", flush=True)
        subprocess.run([sys.executable, "-B", SUITE / "headless_cases.py", *command],
                       check=True, env=child)
        for relative, stamp in hashes.items():
            if digest(Path(relative)) != stamp:
                raise RuntimeError(f"{name} changed shared fixture {relative}")
        current = report.read_bytes(), details.read_bytes()
        if reference is None:
            reference = current
        if current != reference or not current[0] or len(current[0].splitlines()) != len(current[1].splitlines()):
            raise RuntimeError(f"{name} call outcomes or assertion records differ")
        print(f"{name} passed {len(current[0].splitlines())} scripted calls", flush=True)

    # The full inventory includes zero rows so exclusions remain visible.
    counts = methods(reference[0])
    manifest = dict(target=TARGET, bindings=list(peers), sha256=hashes, per_binding=counts,
                    vectors_sha256=digest(ABI / "tests/vectors.tsv"),
                    **evidence(line.split("\t") for line in reference[1].decode("utf-8").splitlines()),
                    limitations=["Headless ABI calls and callbacks only",
                                 "No devices, live desktop, external network, account selection or worker launch",
                                 "No signed setup calls counted as binding tests",
                                 "See methods.tsv for untested and error-only entries"])
    Path("summary.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    out.mkdir(parents=True, exist_ok=True)
    for name in ("reports", "details"):
        shutil.copytree(name, out / name)
    for name in ("methods.tsv", "summary.json"):
        shutil.copyfile(name, out / name)
    print(f"Equal reports for {', '.join(peers)} in {counts['domains']} domains, "
          f"{counts['covered']} of {counts['declared']} methods or prefixes, "
          f"{counts['ok']} with an OK result, {counts['error']} with an expected error.")


if __name__ == "__main__":
    if not __debug__ or sys.platform not in ("win32", "linux"):
        raise SystemExit("Use native Windows or Linux Python 3.11+ with assertions enabled")
    if sys.argv[1:] == ["--setup"]:
        from signed_player_cases import prepare
        if WIN:
            handles = [os.add_dll_directory(p) for p in os.environ["STREAMING_PEER_DLL_DIRS"].split(os.pathsep)]
        prepare(ABI)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--lib-dir", type=Path, required=True, help=f"directory containing {ABI_NAME}")
        parser.add_argument("--dll-dir", type=Path, action="append", default=[],
                            help="Windows DLL dependency directory, repeat as needed")
        parser.add_argument("--out", type=Path, required=True, help="new or empty report directory")
        args = parser.parse_args()
        lib = args.lib_dir.resolve(strict=True)
        out = args.out.resolve()
        if out.exists() and any(out.iterdir()):
            parser.error("choose a new or empty report directory")
        dirs = [p.resolve(strict=True) for p in args.dll_dir]
        if WIN:
            dirs.append(lib)
        with TemporaryDirectory(prefix="sdk-peers-") as scratch, chdir(scratch):
            run(lib, dirs, out)
