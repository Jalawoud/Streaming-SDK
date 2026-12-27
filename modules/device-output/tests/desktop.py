"""Build and sign a C backend that acknowledges test events without sending them."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

test = Path(__file__).resolve().parent
sys.path.insert(0, str(test.parents[1]))
from publish import publish

binary, module, contract, target = sys.argv[1:]
with tempfile.TemporaryDirectory() as scratch:
    root = Path(scratch).resolve()
    key = root / "key.pem"
    lib = root / "provider.so"
    repo = root / "feed"
    config = root / "modules.json"
    subprocess.run(["cc", "-Wall", "-Werror", "-fPIC", "-shared", test/"desktop.c", "-o", lib], check=True)
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    config.write_text(json.dumps({module: dict(key=der[-32:].hex(), repository=str(repo))}))
    publish(repo, key, lib, module, contract, target, "0.1.1")
    subprocess.run([binary], env=dict(os.environ, STREAMING_MODULES=str(config)), check=True)
