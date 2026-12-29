#!/usr/bin/env python3
"""Bundle one SDK session adapter, one portable library and a descriptor for signing."""
from argparse import ArgumentParser
import json
from pathlib import Path
from struct import pack


def read(path, limit):
    if not path.is_file() or not 0 < path.stat().st_size <= limit:
        raise ValueError(f"expected a nonempty regular file of at most {limit} bytes at {path}")
    with path.open('rb') as stream:
        data = stream.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError("input size changed while reading")
    return data


def bundle(policy, adapter, library):
    # No invocation, symbol inspection, compression, platform detection or
    # automatic selection. The broker validates this signed policy at review.
    metadata = read(policy, 8192)
    json.loads(metadata)
    image = read(adapter, 64 << 20)
    body = read(library, 64 << 20)
    return b'STREAMING-PORTABLE-SESSION-V1\x00' + pack('<II', len(metadata), len(image)) + metadata + image + body


def main():
    parser = ArgumentParser(description=__doc__)
    for name in ('policy','adapter','library','output'):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    data = bundle(args.policy, args.adapter, args.library)
    with args.output.open('xb') as f:
        f.write(data)


if __name__ == '__main__':
    main()
