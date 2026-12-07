#!/bin/sh
set -eu
for solver in minion sat; do
    for model in min-catch max-catch min-nested max-nested min-constant-catch max-constant-catch; do
        printf '%s / %s\n' "$solver" "$model"
        conjure-oxide -q --solver="$solver" test-solve "$model.essence"
    done
done
for expander in native via-solver; do
    conjure-oxide -q --comprehension-expander="$expander" solve --number-of-solutions=all --output-format=json dependent.essence
done
