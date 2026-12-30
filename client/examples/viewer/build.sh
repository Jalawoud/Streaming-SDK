#!/bin/sh
set -eu
output=${1:?pass a staging directory}
src=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
for name in controls meter beacon palette quiet center light paint; do
  case $name in
    controls) role=desktop-input;;
    meter|beacon|palette) role=video-filter;;
    quiet|center|light|paint) role=session-hooks;;
  esac
  mkdir -p "$output/$name/core-plugins"
  cp "$src/$name"/*.json "$output/$name/core-plugins/"
  ${CC:-cc} -std=c11 -O2 -Wall -Wextra -Werror -shared -fPIC -I"$src/../../include" \
     "$src/$name/$name.c" -o "$output/$name/core-plugins/core.$role.$name.so"
done
