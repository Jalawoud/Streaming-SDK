"""Build the worker used by the SDK's signed channel qualification tests."""
from argparse import ArgumentParser
from pathlib import Path

from isolated_utilities.build import WINDOWS, build_worker


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    target = parser.parse_args().target_dir.resolve()
    worker = target / "debug" / "examples" / ("signed_channels_worker" + (".exe" if WINDOWS else ""))
    source = Path(__file__).resolve().with_suffix("") / "worker.rs"
    build_worker(target, source, worker, extra=("ed25519_dalek",))
    print(worker)


if __name__ == "__main__":
    main()
