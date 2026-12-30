#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
flags=(-std=c++17 -Wall -Wextra -Werror -Iruntime/native -Iclient/include)
pads=(runtime/native/external/input_sdl_{host,worker}.cpp)
cc -std=c11 -Wall -Wextra -Werror -Iruntime/native -Iclient/include \
    -c runtime/native/tests/legacy_pad_provider.c -o "$scratch/legacy-provider.o"
c++ "${flags[@]}" runtime/native/tests/external_input_sdl.cpp "${pads[@]}" \
    "$scratch/legacy-provider.o" $(pkg-config --cflags --libs sdl2) -o "$scratch/pads"
c++ "${flags[@]}" runtime/native/tests/external_input.cpp "${pads[@]}" \
    runtime/native/external/input_{host,worker}.cpp \
    $(pkg-config --cflags --libs sdl2) -o "$scratch/input"
"$scratch/pads"
"$scratch/input"
