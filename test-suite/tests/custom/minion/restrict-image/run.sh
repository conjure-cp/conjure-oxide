#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | length == 18 and (map([.f,.x]) | unique | length) == 18 and
                all(.[]; .y == .z and .n == (if (.f | has("1")) then 1 else 0 end) and
                    .y == (if .x == 1 then (.f["1"] // -1) else -1 end)))' >/dev/null
    done
done
echo "All assignments agree."
