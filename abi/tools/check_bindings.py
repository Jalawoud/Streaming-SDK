#!/usr/bin/env python3
"""Check C entry-point references and the SDK dependency boundary of the Rust binding."""
from pathlib import Path
import re
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "bindings"
# Kotlin calls the Java wrapper. Both are exercised separately in the JVM tests.
BINDINGS = {
    "C++": ["cpp/*.hpp"],
    "Rust FFI": ["rust/src/sys.rs"],
    "Rust": ["rust/src/**/*.rs"],
    "Python": ["python/streaming_sdk.py"],
    "JNI": ["jvm/src/main/cpp/*.cpp"],
    "Go": ["go/*.go", "go/*.c"],
    "C#": ["csharp/*.cs"],
    "Swift": ["apple/Sources/Streaming/*.swift"],
    "Objective-C": ["apple/Sources/StreamingObjC/*.m"],
}
SYMBOL = re.compile(r"\bstreaming_(?:abi_version|[a-z0-9_]+_v[0-9]+)\b")
EXPORT = re.compile(r"^\s*(?:void|u?int32_t)\s+(streaming_\w+)\s*\(", re.MULTILINE)


def manifest(path):
    return tomllib.loads((path / "Cargo.toml").read_text(encoding="utf-8"))


def runtime_dependencies(package):
    for section in (package, *package.get("target", {}).values()):
        for kind in ("dependencies", "build-dependencies"):
            for name, spec in section.get(kind, {}).items():
                yield name, spec if isinstance(spec, dict) else {"version": spec}


def check_wrapper(package):
    for name, dep in runtime_dependencies(package):
        if (name not in {"serde", "serde_json"} or dep.get("package", name) != name
                or not dep.get("optional") or "version" not in dep
                or any(source in dep for source in ("path", "git", "workspace"))):
            raise ValueError(f"unexpected Rust wrapper dependency {name}")


def check():
    exports = {name for path in (ROOT / "include").glob("*.h")
               for name in EXPORT.findall(path.read_text(encoding="utf-8"))}
    if not exports:
        raise ValueError("no exported C declarations")
    for language, patterns in BINDINGS.items():
        sources = [path for pattern in patterns for path in SRC.glob(pattern)
                   if not path.name.endswith("_test.go")
                   and (language != "Rust" or path.name != "sys.rs")]
        references = {name for path in sources
                      for name in SYMBOL.findall(path.read_text(encoding="utf-8"))}
        if references != exports:
            raise ValueError(f"{language} C reference mismatch: {sorted(references ^ exports)}")

    # The public wrapper must also compile outside the SDK tree. Its embedded
    # mode resolves the very same externs in the final application's link.
    check_wrapper(manifest(SRC / "rust"))
    workers = ROOT.parent / "host/examples/plugin-interfaces"
    for path in (ROOT / "examples/rust-embedded", ROOT.parent / "host/examples/standalone",
                 ROOT.parent / "examples/host-plugins", ROOT.parent / "examples/client",
                 ROOT.parent / "plugins/companion", workers / "display-client",
                 workers / "consumer", workers / "provider"):
        package = manifest(path)
        library = path == workers / "display-client"
        allowed = {"streaming-sdk", "serde", "serde_json"}
        if not library:
            allowed.add("streaming-abi")
        if path in (workers / "consumer", workers / "provider"):
            allowed.add("example-display-client")
        for name, dep in runtime_dependencies(package):
            if name not in allowed or dep.get("package", name) != name:
                raise ValueError(f"{path} uses backend dependency {name}")
        deps = package["dependencies"]
        if "streaming-sdk" not in deps:
            raise ValueError(f"{path} must use the Rust binding")
        if not library and ("embedded" not in deps["streaming-sdk"].get("features", [])
                            or "streaming-abi" not in deps):
            raise ValueError(f"{path} must link the embedded C provider")
        for folder in ("src", "examples", "android"):
            for source in (path / folder).rglob("*.rs"):
                text = source.read_text(encoding="utf-8")
                if re.search(r"\bstreaming_abi\b", text.replace("extern crate streaming_abi as _;", "")):
                    raise ValueError(f"direct Rust implementation reference in {source}")
    print(f"Checked {len(exports)} C entry points and the embedded Rust examples.")


if __name__ == "__main__":
    check()
