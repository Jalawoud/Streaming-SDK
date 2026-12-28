"""Verify the released AAR and its independent minified consumer APK."""

import argparse
import io
import struct
import zipfile
from pathlib import Path


CHECK = Path(__file__).resolve().parent
ABIS = {"armeabi-v7a": 40, "arm64-v8a": 183, "x86": 3, "x86_64": 62}
PAGE = 16384


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def check_library(apk, raw_apk, abi, name):
    path = f"lib/{abi}/{name}"
    entry = apk.getinfo(path)
    # The local ZIP header contains the padding for direct APK loading.
    raw_apk.seek(entry.header_offset + 26)
    lengths = struct.unpack("<HH", raw_apk.read(4))
    require(entry.compress_type == zipfile.ZIP_STORED, f"{path} is compressed")
    require((raw_apk.tell() + sum(lengths)) % PAGE == 0, f"{path} lacks ZIP alignment")
    image = apk.read(entry)
    require(image[:4] == b"\x7fELF" and struct.unpack_from("<H", image, 18)[0] == ABIS[abi],
            f"Wrong architecture for {path}")
    if abi in ("arm64-v8a", "x86_64"):
        # Check each ELF64 PT_LOAD segment for a 16 KiB device.
        table = struct.unpack_from("<Q", image, 32)[0]
        size, count = struct.unpack_from("<HH", image, 54)
        loads = 0
        for index in range(count):
            kind, _, offset, address, _, _, _, align = struct.unpack_from(
                "<IIQQQQQQ", image, table + index * size)
            if kind == 1:
                loads += 1
                require(align >= PAGE and (address - offset) % PAGE == 0,
                        f"{path} has a misaligned load segment")
        require(loads, f"No load segments in {path}")
    return image


def verify(aar_path, apk_path):
    with zipfile.ZipFile(aar_path) as aar, zipfile.ZipFile(apk_path) as apk, apk_path.open("rb") as raw:
        with zipfile.ZipFile(io.BytesIO(aar.read("classes.jar"))) as classes:
            for cls in ("Host", "Plugin", "Streaming", "AndroidMedia", "Bridge"):
                classes.getinfo(f"org/streaming/portable/sdk/{cls}.class")
        for header in ("streaming_portable.h", "streaming_portable.hpp", "streaming_portable_jni.h"):
            aar.getinfo(f"prefab/modules/streaming_portable_jni/include/{header}")
        for abi in ABIS:
            runtime = check_library(apk, raw, abi, "libstreaming_portable_jni.so")
            require(runtime == aar.read(f"jni/{abi}/libstreaming_portable_jni.so"),
                    f"The {abi} APK ships a different JNI library")
            check_library(apk, raw, abi, "libcheck_sdk.so")
            check_library(apk, raw, abi, "libcheck_plugin.so")
            print(f"{abi} passed packaging checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aar", type=Path, default=CHECK.parent / "build/outputs/aar/streaming-release.aar")
    parser.add_argument("--apk", type=Path, default=CHECK / "build/outputs/apk/release/check-release-unsigned.apk")
    args = parser.parse_args()
    verify(args.aar, args.apk)
