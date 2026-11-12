#!/bin/sh
set -eu
for solver in minion sat; do
    for model in min-catch max-catch min-constant-catch max-constant-catch; do
        printf '%s / %s\n' "$solver" "$model"
        conjure-oxide -q --solver="$solver" test-solve "$model.essence"
    done
    # Conjure's solver rejects dependent extremum bounds; capture these unique hand-checked outputs.
    for model in min-nested max-nested; do
        printf '%s / %s\n' "$solver" "$model"
        conjure-oxide -q --solver="$solver" solve --number-of-solutions=all --output-format=json "$model.essence"
    done
done
