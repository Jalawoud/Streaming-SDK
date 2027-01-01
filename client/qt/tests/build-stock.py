"""Build unsigned, role-specific client-worker/3 test packages from the client source root."""
import argparse
import hashlib
import os
from pathlib import Path
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="private artifact directory")
    parser.add_argument("--sdk", type=Path, default=Path(__file__).resolve().parents[3])
    args = parser.parse_args()
    if sys.platform not in ("linux", "win32"):
        parser.error("this worker qualification supports Linux and Windows")
    if not Path("updates/channels.json").is_file():
        parser.error("run from the client source root containing updates/channels.json")
    builder = args.sdk.resolve() / "modules/release"
    if not (builder / "build.py").is_file():
        parser.error("select an SDK tree with modules/release/build.py")
    sys.path.insert(0, str(builder))
    import build

    args.out.mkdir(parents=True, exist_ok=True)
    target = build.WINDOWS if sys.platform == "win32" else build.LINUX
    os.environ.setdefault("CARGO_NET_OFFLINE", "true")
    with tempfile.TemporaryDirectory(dir=args.out) as temp:
        # Reuse an explicitly configured build cache. Otherwise keep Cargo
        # output with the disposable intermediates, outside the checkout.
        os.environ.setdefault("CARGO_TARGET_DIR", str(Path(temp).resolve() / "target"))
        count = 0
        for name, platform, package in build.client_workers(target, Path(temp)):
            item = args.out / (name + "--" + platform + ".bin")
            data = package.read_bytes()
            if item.exists():
                if item.read_bytes() != data:
                    parser.error(f"refusing to overwrite a different package at {item}")
            else:
                with item.open("xb") as stream:
                    stream.write(data)
            print(item.name, hashlib.sha256(data).hexdigest(), flush=True)
            count += 1
        if not count:
            parser.error("the app release channel contains no applicable workers")


if __name__ == "__main__":
    main()
