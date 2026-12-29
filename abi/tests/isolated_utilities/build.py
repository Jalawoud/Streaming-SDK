"""Use the same locked sources for a private embedded worker and a trusted ABI owner."""
import json
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
ABI = HERE.parents[1]
WINDOWS = os.name == "nt"


def cargo(package, features, target, *, env=None, lto=False):
    options = os.environ.copy()
    if env:
        options.update(env)
    if lto:
        options.update(CARGO_PROFILE_DEV_LTO="true", CARGO_PROFILE_DEV_OPT_LEVEL="1")
    options.update(CARGO_PROFILE_DEV_DEBUG="0", CARGO_INCREMENTAL="0")
    command = [
        "cargo", "build", "--lib", "--locked", "--offline",
        "--jobs=" + os.environ.get("CARGO_BUILD_JOBS", "3"),
        "--manifest-path", str(package / "Cargo.toml"), "--target-dir", str(target),
        "--no-default-features", "--features", features,
        "--message-format=json-render-diagnostics",
    ]
    completed = subprocess.run(command, check=True, stdout=subprocess.PIPE, env=options)
    records = (json.loads(line) for line in completed.stdout.splitlines())
    artifacts = {}
    for entry in records:
        if entry["reason"] == "compiler-artifact":
            # Keep both copies of dependencies built for distinct profiles.
            artifacts.setdefault(entry["target"]["name"], []).extend(map(Path, entry["filenames"]))
    return artifacts


def build_worker(target, source, worker, *, extra=(), objects=(), features="host-api", env=None, lto=False):
    """Link one self-contained test worker to the locked, worker-facing SDK."""
    libraries = cargo(ABI, features, target, env=env, lto=lto)
    libraries.update(cargo(ABI / "bindings" / "rust", "embedded", target, env=env, lto=lto))
    crates = ("streaming_abi", "streaming_sdk", "serde_json", "streaming_host_sdk", *extra)
    link_worker(target, source, worker, libraries, crates, objects, lto=lto)
    # A matching owner may use the cdylib from this exact build.
    return libraries


def link_worker(target, source, worker, libraries, crates, objects=(), *, lto=False):
    search = sorted({f.parent for files in libraries.values() for f in files})
    worker.parent.mkdir(parents=True, exist_ok=True)
    command = ["rustc", "--edition=2024", "-Dwarnings", "-C", "strip=symbols"]
    if lto:
        # Match a Cargo dev build with LTO so native calls from unused provider
        # code do not pull desktop dependencies into a value-only test worker.
        command += ["-Clto=fat", "-Copt-level=1", "-Ccodegen-units=1"]
    if triple := os.environ.get("CARGO_BUILD_TARGET"):
        command += ["--target", triple]
        if linker := os.environ.get("CARGO_TARGET_" + triple.upper().replace("-", "_") + "_LINKER"):
            command += ["-C", "linker=" + linker]
    for crate in crates:
        library, = [f for f in libraries[crate] if f.suffix == ".rlib"]
        command += ["--extern", f"{crate}={library}"]
    command += [f"-Ldependency={path}" for path in search]
    for obj in objects:
        command += ["-C", f"link-arg={obj}"]
    command += [str(source), "-o", str(worker)]
    # A long project path and per-unit output directories can exceed the
    # Windows process command line limit. rustc accepts one argument per line.
    args = target / (worker.stem + ".rsp")
    args.write_text("\n".join(command[1:]) + "\n", encoding="utf-8")
    subprocess.run([command[0], "@" + str(args)], check=True)


def build(target, owner=None):
    target = target.resolve()
    worker = target / ("utility-worker.exe" if WINDOWS else "utility-worker")
    build_worker(target, HERE / "worker.rs", worker, extra=("streaming_portable",))
    if owner is None:
        files = cargo(ABI, "host-managers", target)["streaming_abi"]
        owner, = [path for path in files if path.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker
