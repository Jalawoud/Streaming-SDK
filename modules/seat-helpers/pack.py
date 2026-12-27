"""Package one matched Windows release before signing with modules/publish.py."""
import argparse
from pathlib import Path
import struct


def pack(root, policy):
    output = bytearray(b"SEAT01\n")
    for name in ("ManagedSeatController.ps1", "ManagedSeatController.cs", "ChildDesktop.cs",
                 "Amaterasu-Worker.ps1", "amaterasu-seat.exe", "addons/AmaterasuSeat.addon64"):
        path = root / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"missing regular file {name}")
        data = path.read_bytes()
        if not data or len(output) + 4 + len(data) > 64 << 20:
            raise ValueError(f"invalid size for {name}")
        if name.endswith((".ps1", ".cs")):
            if not data.decode().strip() or b"\0" in data or len(data) > 4 << 20:
                raise ValueError(f"invalid text for {name}")
        elif not data.startswith(b"MZ"):
            raise ValueError(f"expected a Windows binary for {name}")
        output.extend(struct.pack("<I", len(data)))
        output.extend(data)
    output.extend(struct.pack("<I6B", 6, *policy))
    if len(output) > 64 << 20:
        raise ValueError("oversize seat package")
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("artifact", type=Path)
    parser.add_argument("--overload-samples", type=int, choices=range(1, 5), default=2)
    parser.add_argument("--contention-samples", type=int, choices=range(2, 9), default=3)
    parser.add_argument("--recovery-samples", type=int, choices=range(2, 9), default=3)
    parser.add_argument("--overload-floor-percent", type=int, choices=range(60, 91), default=65)
    parser.add_argument("--contention-floor-percent", type=int, choices=range(80, 96), default=85)
    parser.add_argument("--recovery-per-mille", type=int, choices=range(5, 51), default=25)
    args = parser.parse_args()
    policy = (args.overload_samples, args.contention_samples, args.recovery_samples,
              args.overload_floor_percent, args.contention_floor_percent, args.recovery_per_mille)
    args.artifact.write_bytes(pack(args.root, policy))
