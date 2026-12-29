"""Check production dependencies for each SDK role across Cargo targets."""
import argparse
from collections import defaultdict
from pathlib import Path
import re
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[1]


def check(directory, role, *options, required=(), forbidden=(), forbidden_features=()):
    # Include platform-specific backends and build dependencies. Tests and the
    # offline input map exporter intentionally exercise both implementations.
    args = ["cargo", "tree", "--locked", "--target", "all", "--edges", "normal,build",
            "--prefix", "depth", "--format", "{p}|{f}", *options]
    output = subprocess.check_output(args, cwd=directory, text=True)
    packages = defaultdict(set)
    invalid = set()
    parents = []
    for line in output.splitlines():
        if "|" not in line:
            continue
        package, features = line.split("|", 1)
        depth, name = re.fullmatch(r"(\d+)(.+)", package.split()[0]).groups()
        del parents[int(depth):]
        if role == "client" and name == "streaming-host-sdk":
            allowed = {"streaming-security", "streaming-sandbox", "streaming-worker-windows"}
            # Only the separately built worker implements the v4 protocol
            # directly. Embedding applications keep using the supervisor.
            if directory == ROOT / "groups/adapter":
                allowed.add("streaming-peer-worker")
            if not parents or parents[-1] not in allowed:
                invalid.add(" -> ".join([*parents, name]))
        parents.append(name)
        packages[name].update(filter(None, features.removesuffix(" (*)").split(",")))

    invalid.update(set(forbidden) & packages.keys())
    for package, feature in forbidden_features:
        if feature in packages.get(package, ()):
            invalid.add(f"{package}/{feature}")
    for name, features in packages.items():
        if name.startswith("streaming-client-") and role != "client":
            invalid.add(name)
        if name.startswith("streaming-host-") and role != "host":
            # The shared worker supervisor and permission mediator use the
            # provider SDK's logging, lifecycle and privilege contracts.
            if name != "streaming-host-sdk" or role != "client":
                invalid.add(name)
        if role != "host" and name in {"streaming-portable", "streaming-portable-session"}:
            invalid.add(name)
        if name == "streaming-redirection":
            invalid.update(f"{name}/{side}" for side in features & {"client", "host"} if side != role)
        if role != "host" and name == "streaming-security" and "host-policies" in features:
            invalid.add("streaming-security/host-policies")
        if role != "host" and name == "streaming-sandbox":
            invalid.update(f"{name}/{f}" for f in features & {"legacy", "native", "security"})
    missing = set(required) - packages.keys()
    if invalid or missing or not packages:
        raise SystemExit(f"{directory} {options} ({role}): unexpected {sorted(invalid)}, "
                         f"missing {sorted(missing)}, found {len(packages)} packages")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ("client", "host"):
        parser.add_argument(f"--{role}", type=Path, help=f"also verify a {role} application workspace")
    apps = parser.parse_args()
    for role, directories in (
        ("client", ["groups", "groups/adapter", "client", "plugins", "runtime", "examples/client"]),
        ("host", ["groups", "groups/adapter", "host", "host-runtime", "host-plugins", "host/examples/standalone", "examples/host-plugins"]),
    ):
        for directory in directories:
            check(ROOT / directory, role, "--workspace", "--all-features")
        app = getattr(apps, role)
        if app:
            check(app, role, "--workspace", required=("streaming-abi",))

    modules = ROOT / "modules"
    members = tomllib.loads((modules / "Cargo.toml").read_text())["workspace"]["members"]
    for manifest in sorted(path for member in members for path in modules.glob(f"{member}/Cargo.toml")):
        data = tomllib.loads(manifest.read_text())
        name = data["package"]["name"]
        if name == "streaming-redirection":
            for role in ("client", "host"):
                check(modules, role, "-p", name, "--features", role, required=(name,))
        else:
            role = next((r for r in ("host", "client") if name.startswith(f"streaming-{r}-")), "shared")
            forbidden = ("libloading",) if name == "streaming-host-input" else ()
            check(modules, role, "-p", name, "--all-features", required=(name,), forbidden=forbidden)

    check(ROOT / "host-runtime", "host", "-p", "streaming-host-runtime", "--no-default-features",
          required=("streaming-host-core", "streaming-host-module-state"),
          forbidden=("streaming-host-apollo", "streaming-host-remote-sessions", "streaming-host-multiuser"))
    check(ROOT / "runtime/streaming", "shared")
    check(ROOT / "abi/bindings/rust", "shared", "--all-features")
    check(ROOT / "host/portable", "host", "--all-features")
    check(ROOT / "abi", "shared", "--no-default-features")
    check(ROOT / "abi", "shared", "--no-default-features", "--features", "host-log-values",
          forbidden=("streaming-host-plugins", "streaming-sandbox", "rusqlite"),
          forbidden_features=(("streaming-abi", "host-api"), ("streaming-abi", "host-managers")))
    check(ROOT / "abi", "client", "--no-default-features", "--features", "client-values",
          required=("streaming-client-sdk",),
          forbidden=("streaming-client-runtime", "streaming-client-plugins", "streaming-client-decode",
                     "streaming-client-input", "streaming-sandbox"),
          forbidden_features=(("streaming-abi", "client"), ("streaming-abi", "client-managers"),
                              ("streaming-abi", "client-modules")))
    check(ROOT / "abi", "host", "--no-default-features", "--features", "host-protocol-values",
          required=("streaming-host-input", "streaming-host-apollo", "streaming-host-remote-sessions"),
          forbidden=("streaming-host-plugins", "streaming-host-desktop-clipboard", "streaming-host-device-output",
                     "streaming-host-display-engine", "streaming-host-encode", "streaming-host-encode-pyrowave",
                     "streaming-host-input-devices", "streaming-host-virtual-screen", "streaming-sandbox"),
          forbidden_features=(("streaming-abi", "host-api"), ("streaming-abi", "host-values")))
    # Metadata must not switch on the ABI's encoder backend or manager,
    # capture and playback controls. Normal host-modules still includes it.
    check(ROOT / "abi", "host", "--no-default-features", "--features", "host-values",
          required=("streaming-host-input", "streaming-host-apollo", "streaming-host-remote-sessions"),
          forbidden=("streaming-host-plugins", "streaming-host-audio", "streaming-host-steam-library",
                     "streaming-host-web-console", "streaming-sandbox"),
          forbidden_features=(("streaming-abi", "streaming-host-encode"),
                              ("streaming-abi", "host-api"), ("streaming-abi", "host-modules"),
                              ("streaming-host-display-engine", "capture")))
    # Local conversions need the public host types but no provider endpoints,
    # management or display capture. Test the combination as well as each part.
    check(ROOT / "abi", "host", "--no-default-features", "--features", "host-api,host-values",
          required=("streaming-host-input-devices", "streaming-host-device-output",
                    "streaming-host-display-engine", "streaming-host-encode"),
          forbidden=("streaming-host-plugins", "streaming-host-audio", "streaming-host-steam-library",
                     "streaming-host-web-console"),
          forbidden_features=(("streaming-abi", "streaming-host-encode"),
                              ("streaming-abi", "host-modules"), ("streaming-abi", "host-managers"),
                              ("streaming-host-display-engine", "capture")))
    for role, profiles in (
        ("client", ["client-api", "client-modules", "client,client-managers,client-modules,compositor"]),
        ("host", ["host-api", "host-console", "host-modules", "host-managers,host-modules"]),
    ):
        for features in profiles:
            required = (f"streaming-{role}-input",) if "-modules" in features else ()
            check(ROOT / "abi", role, "--no-default-features", "--features", features, required=required)
    print("Verified client, host and shared production dependencies across Cargo targets.")


if __name__ == "__main__":
    main()
