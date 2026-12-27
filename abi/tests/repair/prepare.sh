#!/usr/bin/env bash
# Invoked once from the private tests/peers scratch directory on Linux.
set -euo pipefail
sdk=$(cd "$(dirname "$0")/../../.." && pwd -P)
cmake -S "$sdk/modules/client/core-repair" -B repair/build -DBUILD_TESTING=OFF
cmake --build repair/build --target repair --parallel 2
mkdir -p repair/plugins repair/data
cp repair/build/core.video-repair.fsr3.so repair/plugins/
python3 -B - "$sdk/modules/client/core-repair/video-repair.json" <<'PY'
import json
from pathlib import Path
import sys

descriptor = json.loads(Path(sys.argv[1]).read_bytes())
enabled = next(s for s in descriptor["settings"] if s["key"] == "enabled")
enabled["default"] = True
Path("repair/plugins/video-repair.json").write_text(json.dumps(descriptor))
PY
cc -std=c11 -Wall -Wextra -Werror -pedantic -I"$sdk/client/include" \
    "$sdk/abi/tests/repair/reference.c" -Lrepair/plugins -Wl,-rpath,'$ORIGIN/plugins' \
    -l:core.video-repair.fsr3.so -o repair/reference
sha256sum repair/plugins/* | tee -a hashes
LD_LIBRARY_PATH="$PWD/repair/plugins${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" repair/reference > repair/events.tsv
