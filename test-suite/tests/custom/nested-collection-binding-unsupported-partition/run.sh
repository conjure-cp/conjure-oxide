#!/bin/sh
set -eu

for expander in auto native via-solver via-solver-ac; do
    if output=$(conjure-oxide -q --comprehension-expander="$expander" solve --number-of-solutions=all input.essence 2>&1); then
        echo "$expander unexpectedly solved the model" >&2
        exit 1
    fi
    case "$output" in
        "model feature not supported: Apart("*) echo "$expander: unsupported apart" >&2 ;;
        *) echo "$output" >&2; exit 1 ;;
    esac
done
