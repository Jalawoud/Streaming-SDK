"""Build a second implementation of the signed_settings contract through the C ABI.

Set STREAMING_TEST_HOST_WORKERS to the printed directory and run the
streaming-host-plugins signed_settings and signed_files integration tests with --ignored.
This keeps the native SDK example and the ABI version independently runnable.
"""
from argparse import ArgumentParser
from pathlib import Path

from isolated_utilities.build import WINDOWS, build_worker


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    target = parser.parse_args().target_dir.resolve()
    output = target / "debug" / "abi-settings"
    for example, source in (("signed_settings_worker", "worker.rs"), ("signed_files_worker", "files.rs")):
        worker = output / (example + (".exe" if WINDOWS else ""))
        build_worker(target, Path(__file__).resolve().with_suffix("") / source, worker)
    print(output)


if __name__ == "__main__":
    main()
