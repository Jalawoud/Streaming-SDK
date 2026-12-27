#!/bin/sh
# CTest supplies Linux paths. Wine maps the executable, but each DLL name
# reaches the Windows loader as an ordinary UTF-8 argument.
set -eu
: "${WINEPREFIX:?Set WINEPREFIX to a dedicated absolute test directory}"
program=$1
shift
# Iterate over the original arguments, replacing each with its Windows path.
for plugin do
    converted=$(winepath -w "$plugin")
    shift
    set -- "$@" "$converted"
done
exec wine "$program" "$@"
