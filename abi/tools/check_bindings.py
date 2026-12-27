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
    return tomllib.loads((path / "Cargo.toml").read_text(encoding="utf-8"))["dependencies"]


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
    for name, dep in manifest(SRC / "rust").items():
        if name not in {"serde", "serde_json"} or not dep.get("optional") or dep.get("path"):
            raise ValueError(f"unexpected Rust wrapper dependency {name}")
    for path in (ROOT / "examples/rust-embedded", ROOT.parent / "host/examples/standalone",
                 ROOT.parent / "examples/host-plugins", ROOT.parent / "examples/client",
                 ROOT.parent / "plugins/companion"):
        deps = manifest(path)
        if set(deps) - {"streaming-sdk", "streaming-abi", "serde", "serde_json"}:
            raise ValueError(f"{path} uses backend dependencies")
        if "embedded" not in deps["streaming-sdk"]["features"] or "streaming-abi" not in deps:
            raise ValueError(f"{path} must link the embedded C provider")
        for source in (path / "src").rglob("*.rs"):
            if re.search(r"\bstreaming_abi\s*::", source.read_text(encoding="utf-8")):
                raise ValueError(f"direct Rust implementation call in {source}")
    print(f"Checked {len(exports)} C entry points and the embedded Rust examples.")


if __name__ == "__main__":
    check()
