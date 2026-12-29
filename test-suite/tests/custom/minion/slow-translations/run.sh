#!/bin/sh
set -eu
export LC_ALL=C

out=$(mktemp)
trap 'rm -f "$out"' EXIT

for model in */*.essence; do
    for param in "${model%/*}"/*.param; do
        conjure-oxide -q --solver=minion --save-solver-input-file "$out" \
            solve --no-run-solver "$model" "$param" > /dev/null
        printf '%s ' "${param##*/}"
        awk '/^table\(/ { t++ } /^reify\(/ { r++ } END { print t+0, "tables,", r+0, "reifications" }' "$out"
    done
done
