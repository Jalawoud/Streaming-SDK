"""Exact, peerless requests from the shared language-binding vector file."""
from hashlib import sha256
import os
from pathlib import Path

from scenarios import Scenario


VECTORS = Path(__file__).resolve().parents[1] / "vectors.tsv"
# Unlike the full Linux qualification this suite never opens devices, starts
# a worker or uses a real transport. Review new vectors against that boundary.
REVIEWED = "b3e86621ae227b4d2f600c8c398102e68b8624d367f99ad4a3649f0ef3e14f1b"
POSIX_ONLY = {
    ("capture", "gamma.pack"), ("capture", "gamma.read"), ("capture", "gamma.sample"),
    ("capture", "processor.validate"), ("codecs", "pyrowave.supports_dmabuf_size"),
    ("encoder", "drm_pq"),
}


def payload(field):
    if field == "@empty":
        return b""
    if field.startswith("@hex:"):
        return bytes.fromhex(field[5:])
    return field.encode("ascii")


def run():
    data = VECTORS.read_bytes().replace(b"\r\n", b"\n")
    if sha256(data).hexdigest() != REVIEWED:
        raise RuntimeError("Review changed vectors.tsv for device-free use before updating REVIEWED")
    failures = []
    for number, line in enumerate(data.decode("ascii").splitlines(), 1):
        domain, config, method, request, response = line.split("\t")
        # Independent handles preserve the baseline of the binding tests.
        s = Scenario(domain, config.encode("ascii"), peer=False)
        if os.name == "nt" and (domain, method) in POSIX_ONLY:
            s.error(method, payload(request), 3, b"unsupported operation")
        else:
            s.call(method, payload(request), payload(response))
        if s.locations:
            s.locations[0] = ("vectors.tsv", number)
        try:
            s.run(subset=True)
        except AssertionError as error:
            failures.append(f"{VECTORS.name}:{number} {domain}.{method}: {error}")
            if len(failures) == 10:
                break
    if failures:
        raise AssertionError("\n".join(failures))
