#!/usr/bin/env python3
"""Stage a trusted, host-native Streaming SDK shared library and application bindings."""
import argparse
import hashlib
import json
import mmap
from pathlib import Path
import shutil
import sys
import tempfile

import binding_catalog
import catalog
from check_bindings import EXPORT
from native_inventory import INCLUDES, MODULE_HEADERS

ROOT = catalog.ROOT
LIBRARIES = {"linux": "libstreaming_abi.so", "darwin": "libstreaming_abi.dylib",
             "win32": "streaming_abi.dll"}

# Match source paths explicitly. In particular, .NET writes generated C# into obj/.
BINDINGS = {
    "apple": ("Package.swift", "test.sh", "package.sh", "Sources/**/*.modulemap",
              "Sources/**/*.h", "Sources/**/*.m", "Sources/**/*.swift", "Tests/**/*.swift", "Tests/**/*.m"),
    "cpp": ("CMakeLists.txt", "*.hpp", "*.cpp"),
    "csharp": ("*.csproj", "*.cs", "tests/*.csproj", "tests/*.cs"),
    "go": ("go.mod", "*.go", "*.c", "*.h"),
    "jvm": ("CMakeLists.txt", "consumer-rules.pro", "src/**/*.cpp", "src/**/*.java", "src/**/*.kt"),
    "python": ("*.py",),
    "rust": ("Cargo.toml", "Cargo.lock", "build.rs", "src/**/*.rs", "tests/*.rs",
             "generate.sh", "tools/*.py"),
}


def copy_sources(output):
    def copy(directory, *patterns):
        for pattern in patterns:
            files = [p for p in directory.glob(pattern)
                     if not any(s.startswith(".") for s in p.relative_to(directory).parts)]
            if not files:
                raise ValueError(f"missing SDK sources: {directory / pattern}")
            for source in files:
                if source.is_symlink() or not source.is_file():
                    raise ValueError(f"expected a regular source file: {source}")
                dest = output / source.relative_to(ROOT.parent)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, dest)

    copy(ROOT, "*.md", "include/*.h", "contracts/*.tsv", "contracts/roles/*.tsv", "parity/**/*.tsv",
         "tests/*.c", "tests/vectors.tsv")
    for binding, patterns in BINDINGS.items():
        copy(ROOT / "bindings" / binding, "README.md", *patterns)
    for directory in INCLUDES:
        copy(ROOT.parent / directory, "**/*.h")
    copy(ROOT.parent, "BOUNDARIES.md", *MODULE_HEADERS,
         "modules/client/stream_stats.h", "modules/client/policy_stats.h",
         "host/portable/include/streaming_portable.hpp", "client/include/STREAM-COMPAT-LICENSE.txt")
    # Keep notices next to their original paths. Avoid collecting files from
    # local build directories or downloaded dependency trees.
    for notice in ("COPYING", "LICENSE.md", "LICENSE-MIT"):
        if (ROOT.parent / notice).exists():
            copy(ROOT.parent, notice)
    copy(ROOT.parent,
         "client/qml/LICENSE",
         "modules/client/qt-vrr/LICENSE",
         "modules/host/display-engine/native/LICENSE.upstream",
         "modules/host/display-engine/native/vendor/libdisplaydevice/LICENSE",
         "modules/host/display-engine/native/vendor/nlohmann/LICENSE.MIT",
         "modules/host/input-devices/LICENSE.libvirtualgamepad",
         "modules/host/input-devices/macos/LICENSE.inputtino",
         "runtime/native/dualsense/qt/LICENSE",
         "runtime/native/dualsense/qt/third-party/saxense/LICENSE",
         "runtime/streaming/LICENSE.txt",
         "runtime/vendor/common/LICENSE.txt",
         "runtime/vendor/common/enet/LICENSE",
         "runtime/vendor/common/nanors/LICENSE",
         "runtime/vendor/pyro/LICENSE",
         "runtime/vendor/pyro/pyrowave/pyrowave/Granite/LICENSE",
         "runtime/vendor/pyro/pyrowave/pyrowave/Granite/third_party/khronos/vulkan-headers/LICENSE.md",
         "runtime/vendor/pyro/pyrowave/pyrowave/Granite/third_party/volk/LICENSE.md",
         "runtime/vendor/pyro/pyrowave/pyrowave/LICENSE",
         "runtime/vendor/pyro/third-party/lz4/LICENSE")


def exports(abi):
    return {name for path in (abi / "include").glob("*.h")
            for name in EXPORT.findall(path.read_text(encoding="utf-8"))}


def verify_import(path, abi):
    """Distinguish an import library from Cargo's similarly named static archive."""
    with path.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if data[:8] != b"!<arch>\n" or data.find(b"streaming_abi.dll\0") == -1:
            raise ValueError("expected an import archive for streaming_abi.dll "
                             "(Cargo MSVC builds produce streaming_abi.dll.lib)")
        for name in exports(abi):
            # 32-bit x86 cdecl uses one additional leading underscore.
            if all(data.find(f"{prefix}{name}\0".encode()) == -1
                   for prefix in ("__imp_", "__imp__")):
                raise ValueError(f"missing import symbol for {name}")


def verify(library, abi):
    sys.path.insert(0, str(ROOT / "bindings/python"))
    from streaming_sdk import SDK, SDKError, Status

    sdk = SDK(library)  # Loads the trusted native library and requires ABI v1.
    for name in exports(abi):
        getattr(sdk._lib, name)
    contracts = catalog.read_contracts(abi)
    for path, lines in (("include/streaming_catalog.h", catalog.header(contracts)),
                        ("catalog.md", catalog.reference(contracts, abi))):
        if (abi / path).read_bytes() != ("\n".join(lines) + "\n").encode():
            raise ValueError(f"stale {path}, run abi/tools/catalog.py")
    for path, text in binding_catalog.render(binding_catalog.tables()):
        if (abi / "bindings" / path).read_bytes() != text.encode():
            raise ValueError(f"stale {path}, run abi/tools/binding_catalog.py")

    domains = sdk.domains()
    if (not isinstance(domains, list) or not all(isinstance(d, str) for d in domains)
            or "bridge" not in domains or len(set(domains)) != len(domains)):
        raise ValueError("invalid linked domain list")
    with sdk.open("bridge") as bridge:
        for domain in domains:
            if domain not in contracts:
                raise ValueError(f"unknown linked domain: {domain}")
            table = abi / "contracts" / f"{domain}.tsv"
            expected = table.read_bytes()
            roles = table.parent / "roles" / table.name
            if roles.exists():
                # The same Cargo features also expose these single-role domains.
                linked = {"shared"} | {feature for feature, marker in (
                    ("host-modules", "scheduling"), ("client-modules", "players"),
                    ("host-managers", "packages"), ("client-managers", "repository"),
                ) if marker in domains}
                if domain == "client":
                    # A deferred handle never creates a player, accesses a
                    # device or installs a plugin manager. The local model
                    # refuses this selector before allocating a handle.
                    try:
                        setup = sdk.open("client", {"deferred": True})
                    except SDKError as error:
                        if error.code != Status.INVALID:
                            raise
                    else:
                        setup.close()
                        linked.add("client")
                # Metadata-only builds also provide the host keymap without devices.
                if domain == "keymap" and json.loads(bridge.call(
                        "constants", b"streaming_host_input::host::KEYS")):
                    linked.add("host-protocol-values")
                rows = []
                for row, declaration in zip(expected.splitlines(True), roles.read_text().splitlines(), strict=True):
                    method, role = declaration.split("\t")
                    if method.encode() != row.split(b"\t", 1)[0]:
                        raise ValueError(f"role mismatch for {domain}.{method}")
                    if role in linked:
                        rows.append(row)
                expected = b"".join(rows)
            if bridge.call("catalog", domain.encode()) != expected:
                raise ValueError(f"stale linked contract: {domain}")
    return sorted(domains)


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True, help="trusted SDK library to load and verify")
    parser.add_argument("--import-library", type=Path, help="matching Windows .lib or .dll.a")
    parser.add_argument("--output", type=Path, required=True, help="new application SDK directory")
    args = parser.parse_args()
    if sys.platform not in LIBRARIES:
        parser.error("run natively on Linux, macOS or Windows")
    if args.import_library and (sys.platform != "win32" or
                                not args.import_library.name.lower().endswith((".lib", ".dll.a"))):
        parser.error("--import-library requires a Windows .lib or .dll.a on Windows")
    if args.output.exists() or args.output.is_symlink():
        parser.error(f"output already exists: {args.output}")
    try:
        library = args.library.resolve(strict=True)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=args.output.parent) as temp:
            stage = Path(temp) / "sdk"
            copy_sources(stage)
            (stage / "README.md").write_text(
                "# Streaming SDK for applications\n\n"
                "Start with [using the staged directory](abi/distribution.md#use-the-staged-directory).\n"
                "The [manifest](manifest.json) identifies the native library and its linked domains.\n"
                "All [bindings](abi/README.md) use that library. Supply the platform dependencies\n"
                "and any external providers required by your application separately.\n",
                encoding="utf-8", newline="\n")
            checksum = digest(library)
            domains = verify(library, stage / "abi")
            runtime = stage / "lib" / LIBRARIES[sys.platform]
            runtime.parent.mkdir()
            shutil.copy2(library, runtime)
            if digest(runtime) != checksum:
                raise ValueError("library changed during staging")
            manifest = dict(abi_version=1, library=runtime.relative_to(stage).as_posix(),
                            library_sha256=checksum, domains=domains)
            if args.import_library:
                msvc = args.import_library.suffix.lower() == ".lib"
                name = "streaming_abi.lib" if msvc else "libstreaming_abi.dll.a"
                archive = runtime.parent / name
                shutil.copy2(args.import_library, archive)
                verify_import(archive, stage / "abi")
                manifest.update(import_library=archive.relative_to(stage).as_posix(),
                                import_library_sha256=digest(archive))
            (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
            stage.rename(args.output)
    except (OSError, ValueError, RuntimeError, AttributeError) as error:
        parser.error(str(error))
    print(f"Staged ABI v1 with {len(domains)} verified domains in {args.output}")


if __name__ == "__main__":
    main()
