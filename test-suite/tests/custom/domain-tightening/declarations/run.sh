#!/bin/sh
set -eu
export LC_ALL=C
trace=$(mktemp)
trap 'rm -f "$trace"' EXIT

# The first trace entry is the model after tightening and before representation selection.
for model in *.essence; do
    conjure-oxide solve "$model" --no-run-solver --rule-trace "$trace" > /dev/null
    echo "$model"
    awk '/^--$/ { exit } /^Model before rewriting:/ { next } NF { $1 = $1; print }' "$trace"
done
