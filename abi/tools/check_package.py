"""Test consumers inside a trusted SDK staged by package_sdk.py, outside the checkout."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from package_sdk import digest


def check(kit, build, full_linux):
    manifest = json.loads((kit / "manifest.json").read_bytes())
    library = kit / manifest["library"]
    lib = library.parent
    if digest(library) != manifest["library_sha256"]:
        raise ValueError("staged library changed")
    if sys.platform == "win32":
        archive = kit / manifest["import_library"]
        if digest(archive) != manifest["import_library_sha256"]:
            raise ValueError("staged import library changed")
    search = {"darwin": "DYLD_LIBRARY_PATH", "linux": "LD_LIBRARY_PATH", "win32": "PATH"}[sys.platform]
    env = os.environ.copy()
    env[search] = os.pathsep.join([str(lib), *([env[search]] if env.get(search) else [])])
    env.update(STREAMING_ABI_LIB_DIR=str(lib), STREAMING_ABI_LIBRARY=str(library),
               CARGO_TARGET_DIR=str(build / "rust"))
    env.pop("STREAMING_VECTORS", None)
    if full_linux:
        env["STREAMING_VECTORS"] = str(kit / "abi/tests/vectors.tsv")

    def run(*args, cwd=kit, **extra):
        subprocess.run(args, cwd=cwd, check=True, env={**env, **extra})

    def cmake(binding, *options):
        out = build / binding
        run("cmake", "-S", f"abi/bindings/{binding}", "-B", out, f"-DCMAKE_LIBRARY_PATH={lib}",
            "-DBUILD_TESTING=ON", *options)
        run("cmake", "--build", out, "--config", "Debug")
        run("ctest", "--test-dir", out, "-C", "Debug", "--output-on-failure", "--no-tests=error")

    selection = () if "logs" in manifest["domains"] else (
        "--test", "bridge", "--test", "extensions", "--test", "state", "--test", "layout")
    run("cargo", "test", "--locked", "--manifest-path", "abi/bindings/rust/Cargo.toml", *selection)
    cmake("cpp")
    run(sys.executable, "-B", "-m", "unittest", "test_streaming_sdk", cwd=kit / "abi/bindings/python")
    if sys.platform == "darwin" or full_linux:
        run("bash", "abi/bindings/apple/test.sh", lib)
    if full_linux:
        run("cc", "-std=c11", "-pthread", "-Iabi/include", "abi/tests/abi.c",
            f"-L{lib}", "-lstreaming_abi", "-o", build / "c")
        run(build / "c")
        compiler = env.get("KOTLINC_EXECUTABLE") or shutil.which("kotlinc")
        if not compiler:
            raise ValueError("Kotlin compiler required for full conformance")
        cmake("jvm", f"-DKOTLINC_EXECUTABLE={compiler}")
        run("go", "test", "-race", "-count=1", ".", cwd=kit / "abi/bindings/go",
            CGO_ENABLED="1", CGO_LDFLAGS=f"-L{lib}")
        run("dotnet", "run", "--project", "abi/bindings/csharp/tests/Conformance.csproj",
            UseArtifactsOutput="true", ArtifactsPath=str(build / "managed"), UseSharedCompilation="false")
    if digest(library) != manifest["library_sha256"]:
        raise ValueError("library changed during consumer tests")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path)
    parser.add_argument("--full-linux", action="store_true",
                        help="require the all-feature Linux SDK and all ten consumer toolchains")
    args = parser.parse_args()
    if args.full_linux and sys.platform != "linux":
        parser.error("--full-linux requires Linux")
    with TemporaryDirectory() as tmp:
        check(args.kit.resolve(strict=True), Path(tmp), args.full_linux)
    print("Staged SDK conformance passed")


if __name__ == "__main__":
    main()
