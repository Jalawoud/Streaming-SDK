#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
# Link the callback facade and the device broker separately, as in production.
for role in worker host; do
  c++ -std=c++17 -O2 -Wall -Wextra -Werror -Iclient/include -Iruntime/native/external \
    "runtime/native/tests/external_audio_$role.cpp" "runtime/native/external/audio_$role.cpp" \
    $(pkg-config --cflags --libs sdl2) -pthread -o "$scratch/$role"
  SDL_AUDIODRIVER=dummy "$scratch/$role"
done
