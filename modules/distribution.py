"""Assemble the modular Linux distribution and publish compatible component builds."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from publish import publish

HERE = Path(__file__).resolve().parent
HOST = {
    "host.protocol.apollo": "streaming_host_apollo",
    "host.session.remote": "streaming_host_remote_sessions",
    "host.device.redirection": "streaming_redirection",
    "host.input.devices": "streaming_host_input_devices",
    "host.audio.capture": "streaming_host_audio",
    "host.video.display": "streaming_host_display_engine",
    "host.library.steam": "streaming_host_steam_library",
    "host.video.encoder": "streaming_host_encode",
}
SEAT = "host.session.seats"


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def digest(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def client_target(source, package, binary):
    """Pick a workspace binary, preserving the name chosen by the consumer."""
    metadata = json.loads(output("cargo", "metadata", "--no-deps", "--format-version=1",
                                 "--locked", "--offline", cwd=source))
    members = metadata["workspace_members" if package or binary else "workspace_default_members"]
    candidates = []
    for member in metadata["packages"]:
        if member["id"] not in members or package and package != member["name"]:
            continue
        selected = binary or member.get("default_run")
        for target in member["targets"]:
            if "bin" in target["kind"] and (not selected or target["name"] == selected):
                candidates.append((member["name"], target["name"]))
    if len(candidates) != 1:
        choices = ", ".join(f"{pkg}/{name}" for pkg, name in candidates) or "none"
        raise ValueError(f"expected one client binary, found {choices}. Select with --package and --bin")
    if candidates[0][1] in {"streaming-runtime", "active", "bundled", "core-plugins", "libexec"}:
        raise ValueError(f"{candidates[0][1]} is reserved by the distribution")
    return candidates[0]


def prepare_host(src, staging):
    # Never modify a checkout's Cargo workspaces, toolchain or ordinary build.
    staging.mkdir(parents=True)
    local = (src/"vibeshine_sdk/Cargo.toml").is_file()
    sdk_root = Path("streaming-sdk" if local else "sdk")
    for path in ("Cargo.toml", "Cargo.lock"):
        shutil.copy2(src/path, staging/path)
    trees = ["crates", "src", "tools/invariant-lints", sdk_root/"modules"]
    if (src/"updates/channels.json").is_file():
        (staging/"updates").mkdir()
        shutil.copy2(src/"updates/channels.json", staging/"updates/channels.json")
    if local:
        trees.append("vibeshine_sdk")
    for name in ("host", "host-plugins", "host-runtime", "groups"):
        if (src/sdk_root/name).is_dir():
            trees.append(sdk_root/name)
    # The embedded C API links streaming-compat, but needs neither the SDL
    # player nor the other languages' toolchains and build directories.
    abi = sdk_root/"abi"
    if (src/abi/"Cargo.toml").is_file():
        trees.extend([sdk_root/"runtime/streaming", abi/"src", abi/"include",
                      abi/"contracts", abi/"bindings/rust"])
        (staging/abi).mkdir(parents=True)
        shutil.copy2(src/abi/"build.rs", staging/abi/"build.rs")
        # The host embeds the C symbols. Building the additional staticlib
        # would require static copies of the providers shipped as dylibs.
        manifest, count = re.subn(r"(?m)^crate-type\s*=\s*\[[^]]+\]",
                                  'crate-type = ["rlib"]', (src/abi/"Cargo.toml").read_text())
        if count != 1:
            raise ValueError("expected one embedded ABI library target")
        (staging/abi/"Cargo.toml").write_text(manifest)
    for name in trees:
        # A reused target directory may have been built after these sources
        # were modified, e.g. when producing a fix against an older baseline.
        # Fresh staging mtimes keep native build.rs inputs in sync with Rust.
        shutil.copytree(src/name, staging/name, copy_function=shutil.copy, ignore=shutil.ignore_patterns(
            "target", ".git", "node_modules", "__pycache__"))
    # Several SDK workspaces share the same root-level source files.
    for file in (src/sdk_root).glob("*.rs"):
        shutil.copy2(file, staging/sdk_root/file.name)
    sdk = staging/"vibeshine_sdk" if local else staging/sdk_root/"host"
    modules = staging/sdk_root/"modules"
    providers = staging/"crates" if local else modules/"host"
    redirect = providers/"desktop-clipboard" if local else modules/"redirection"
    libraries = dict(HOST)
    if local:
        libraries["host.device.redirection"] = "streaming_host_desktop_clipboard"
        # In this layout the host imports these implementation crates directly.
        # Link each into its owning dylib, as in the SDK's combined providers.
        for owner, child in (("display-engine", "virtual-screen"), ("encode", "encode-pyrowave")):
            with (providers/owner/"Cargo.toml").open("a") as f:
                f.write(f'\n[dependencies.vibeshine-{child}]\npath = "../{child}"\n')
            with (providers/owner/"src/lib.rs").open("a") as f:
                f.write(f'\npub use vibeshine_{child.replace("-", "_")};\n')

    # One shared SDK owns common dependency instances. Cargo rejects duplicate
    # copies of a dependency across Rust dylibs.
    names = ("apollo-compat", "remote-sessions", "input-devices", "audio",
             "display-engine", "steam-library", "encode")
    roots = [sdk, redirect, *(providers/name for name in names)]
    seat = staging/"crates/linux-seat"
    if (seat/"Cargo.toml").is_file() and "amaterasu-linux-seat" in (
        staging/"crates/vibeshine-host/Cargo.toml"
    ).read_text():
        libraries[SEAT] = "amaterasu_linux_seat"
        roots.append(seat)
    for root in roots:
        with (root/"Cargo.toml").open("a") as f:
            f.write('\n[lib]\ncrate-type = ["dylib"]\n')
    manifest = sdk/"Cargo.toml"
    updates = os.path.relpath(modules/"updates", sdk)
    manifest.write_text(manifest.read_text().replace("[dependencies]", f"""[dependencies]
streaming-updates = {{ path = "{updates}" }}
libloading = "0.8.9"
libc = "0.2"
image = {{ version = "0.25.10", default-features = false, features = ["png", "jpeg", "webp"] }}""", 1))
    with (sdk/"src/lib.rs").open("a") as f:
        for dep in ("streaming_updates", "libloading", "libc", "image"):
            f.write(f"\nextern crate {dep};\n")
    return libraries


def stage_host(src, build, profile, cargo):
    staging = build / "source"
    libraries = prepare_host(src, staging)
    # Both the Rust SDK dylib and the executable call AWS-LC. Static copies
    # give them different provider state and break operator authentication.
    # Keep the Cargo-selected, version-prefixed image private to the package.
    env = dict(os.environ, CARGO_TARGET_DIR=str(build.parent/"cargo"), RUSTFLAGS="-C prefer-dynamic",
               CARGO_PROFILE_RELEASE_LTO="false", AWS_LC_SYS_STATIC="0", AWS_LC_SYS_CMAKE_BUILDER="1")
    flags = ["--release"] if profile == "release" else []
    # Staging changes the SDK dependency graph. Resolve it once, then lock it.
    core = "streaming-host-core" if (staging/"sdk/host-runtime/Cargo.toml").is_file() else "vibeshine-core"
    result = output(*cargo, "build", *flags, "--offline", "-p", core,
                    "--message-format=json-render-diagnostics", cwd=staging, env=env)
    directories = [Path(msg["out_dir"]) for msg in map(json.loads, result.splitlines())
                   if msg.get("reason") == "build-script-executed" and "#aws-lc-sys@" in msg["package_id"]]
    library, = [p for directory in directories for p in directory.rglob("libaws_lc_*_crypto.so")]
    subprocess.run([*cargo, "rustc", "--offline", "--locked", *flags, "-p", "vibeshine-host",
                    "--bin", "vibeshine-core", "--", "-L", f"native={library.parent}",
                    "-l", f"dylib={library.name[3:-3]}"],
                   cwd=staging, env=env, check=True)
    target = build.parent/"cargo"/profile
    # Ship only the loader's exact SONAME. Do not copy symlinks to the build tree.
    deps = output("readelf", "-d", target/"vibeshine-core", target/"libstreaming_host_sdk.so",
                  env=dict(os.environ, LC_ALL="C"))
    names = set(re.findall(r"\(NEEDED\).*?\[(libaws_lc_\w+_crypto\.so(?:\.\d+)*)\]", deps))
    if len(names) != 1:
        raise ValueError(f"expected exactly one shared AWS-LC library, got {sorted(names)}")
    soname, = names
    return target/"vibeshine-core", {
        key: target/f"lib{stem}.so" for key, stem in libraries.items()
    }, [target/"libstreaming_host_sdk.so", library.with_name(soname),
        *Path(output("rustc", "--print", "target-libdir")).glob("libstd-*.so")]


def assemble(root, exe, providers, support, launcher, peer_worker=None):
    root.mkdir(parents=True, exist_ok=False)
    (root/"active").mkdir()
    (root/"bundled").mkdir()
    backend = root/"streaming-runtime"
    shutil.copy2(exe, backend)
    shutil.copy2(launcher, root/exe.name)
    if peer_worker is not None:
        # The peer review pins this executable separately from the boot
        # libraries. Installing it never selects a participant or grants access.
        (root/"libexec").mkdir()
        shutil.copy2(peer_worker, root/"libexec"/peer_worker.name)
    for path in support:
        shutil.copy2(path, root/path.name)
    # Search only the distribution, never the working directory or plugin feeds.
    subprocess.run(["patchelf", "--force-rpath", "--set-rpath", "$ORIGIN/active:$ORIGIN", backend], check=True)
    base = hashlib.sha256(output("rustc", "-vV").encode())
    for path in [backend, *support, *providers.values()]:
        base.update(bytes.fromhex(digest(path)))
    contract = "distribution/2/" + base.hexdigest()
    components = []
    for name, path in providers.items():
        shutil.copy2(path, root/"bundled"/path.name)
        shutil.copy2(path, root/"active"/path.name)
        components.append(dict(id=name, file=path.name, contract=contract,
                               bundled="0.1.0", digest=digest(path)))
    (root/"components.json").write_text(json.dumps(components, indent=2)+"\n")
    check_links(root)


def check_links(root):
    result = output("ldd", "-r", root/"streaming-runtime", stderr=subprocess.STDOUT,
                    env=dict(os.environ, LC_ALL="C", LD_LIBRARY_PATH=""))
    if "not found" in result or "undefined symbol" in result:
        raise ValueError(result)
    for path in (root/"active").iterdir():
        if str(path) not in result:
            raise ValueError(f"unused provider {path.name}")


def release(args):
    root = args.package.resolve()
    entry, = [c for c in json.loads((root/"components.json").read_text()) if c["id"] == args.module]
    original = root/"bundled"/entry["file"]
    if args.artifact.name != original.name or digest(original) != entry["digest"]:
        raise ValueError("wrong component filename or damaged baseline")
    if args.module in HOST or args.module == SEAT:
        def compiler(lib):
            comments = output("readelf", "-p", ".comment", lib, env=dict(os.environ, LC_ALL="C"))
            versions = set(re.findall(r"rustc version .+", comments))
            if len(versions) != 1:
                raise ValueError("missing or ambiguous Rust toolchain identity")
            return versions
        if compiler(original) != compiler(args.artifact):
            raise ValueError("incompatible Rust toolchain")
    # Link-check against the *original* consumer and all original peers before
    # signing. Only use trusted build output here. Never run downloaded files.
    with tempfile.TemporaryDirectory() as tmp:
        trial = Path(tmp)
        shutil.copytree(root/"bundled", trial/"active")
        for file in root.iterdir():
            if file.is_file():
                shutil.copy2(file, trial/file.name)
        replacement = trial/"active"/entry["file"]
        shutil.copy2(args.artifact, replacement)
        check_links(trial)
        target = re.search(r"^host: (.+)$", output("rustc", "-vV"), re.M)[1]
        publish(args.directory, args.key, replacement, args.module, entry["contract"], target, args.version)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    build = actions.add_parser("build")
    build.add_argument("app", choices=["host", "client"])
    build.add_argument("source", type=Path)
    build.add_argument("package", type=Path)
    build.add_argument("--target-dir", type=Path, required=True)
    build.add_argument("--debug", action="store_true")
    build.add_argument("--peer-worker", action="store_true",
                       help="include the adapter for explicitly approved native library groups")
    build.add_argument("--package", dest="client_package", metavar="NAME",
                       help="client Cargo package in a multi-package workspace")
    build.add_argument("--bin", dest="client_bin", metavar="NAME",
                       help="client executable target in a multi-binary package")
    sign = actions.add_parser("publish")
    for field in ("package", "directory", "key", "artifact"):
        sign.add_argument(field, type=Path)
    sign.add_argument("module", choices=[*HOST, SEAT, "client.network.transport", "client.video.decoder", "client.video.renderer"])
    sign.add_argument("version")
    args = parser.parse_args()
    if args.action == "publish":
        return release(args)
    profile = "debug" if args.debug else "release"
    source = args.source.resolve()
    if args.app == "client":
        try:
            package, binary = client_target(source, args.client_package, args.client_bin)
        except ValueError as error:
            parser.error(str(error))
    elif args.client_package or args.client_bin:
        parser.error("--package and --bin apply only to client builds")
    build = args.target_dir.resolve()
    build.mkdir(parents=True, exist_ok=True)
    cargo = ["codex-project-build", "cargo"] if args.app == "host" and shutil.which("codex-project-build") else ["cargo"]
    flags = [] if args.debug else ["--release"]
    subprocess.run([*cargo, "build", "--locked", "--offline", *flags, "-p", "streaming-updates",
                    "--bin", "streaming-launch", "--target-dir", build/"launcher"], cwd=HERE, check=True)
    launcher = build/"launcher"/profile/"streaming-launch"
    peer_worker = None
    if args.peer_worker:
        target = build/"peer-adapter"
        subprocess.run([*cargo, "build", "--locked", "--offline", *flags,
                        "--manifest-path", HERE.parent/"groups/adapter/Cargo.toml",
                        "--bin", "streaming-peer-worker", "--target-dir", target],
                       cwd=source, check=True)
        peer_worker = target/profile/"streaming-peer-worker"
    if args.app == "host":
        with tempfile.TemporaryDirectory(dir=build) as temp:
            runtime = stage_host(source, Path(temp), profile, cargo)
            assemble(args.package.resolve(), *runtime, launcher, peer_worker)
    else:
        target = build/"client"
        env = dict(os.environ, STREAMING_COMMON_LIBRARY=str(target/profile/"libmoonlight-common-c.so"))
        # Cargo does not forward link arguments from a library dependency.
        # Export callbacks on the final binary without requiring an app build script.
        exports = (HERE/"client-exports.txt").read_text().splitlines()
        subprocess.run([*cargo, "rustc", "--locked", "--offline", *flags, "-p", package,
                        "--bin", binary, "--target-dir", target, "--",
                        *(f"-Clink-arg=-Wl,--export-dynamic-symbol={symbol}" for symbol in exports)],
                       cwd=source, env=env, check=True)
        assemble(args.package.resolve(), target/profile/binary,
                 {"client.network.transport": Path(env["STREAMING_COMMON_LIBRARY"]),
                  "client.video.decoder": target/profile/"libstreaming_client_decode.so",
                  "client.video.renderer": target/profile/"libstreaming_client_render.so"}, [], launcher, peer_worker)
        for folder in ("core-vrr", "core-repair"):
            subprocess.run(["cmake", "-S", HERE/"client"/folder, "-B", build/folder,
                            "-DCMAKE_BUILD_TYPE=Release", "-DBUILD_TESTING=OFF"], check=True)
            jobs = os.environ.get("CMAKE_BUILD_PARALLEL_LEVEL", "4")
            subprocess.run(["cmake", "--build", build/folder, "--parallel", jobs], check=True)
            subprocess.run(["cmake", "--install", build/folder, "--prefix", args.package.resolve()],
                           check=True)


if __name__ == "__main__":
    main()
