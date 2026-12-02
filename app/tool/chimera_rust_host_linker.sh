#!/bin/sh
set -eu
for arg do
    shift
    if [ "$arg" = -lgcc_s ]; then arg=-lunwind; fi
    set -- "$@" "$arg"
done
exec clang "$@"
