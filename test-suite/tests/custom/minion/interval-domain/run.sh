#!/bin/sh
set -eu

model=$(mktemp)
trap 'rm -f "$model"' EXIT

solve() {
    conjure-oxide -q solve --solver=minion --minion-valorder=ascend \
        --save-solver-input-file "$model" --output-format=json "$@" |
        jq -c 'map(.a)'
    grep -E '^(BOUND |DISCRETE |w-inintervalset\()' "$model"
}

solve -n 2 input.essence
# The span is 10, although only six values are allowed.
for threshold in 9 10; do
    solve -n all --minion-discrete-threshold="$threshold" threshold.essence
done
