#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x) == [{x:0,z:0},{x:1,z:1}])' >/dev/null
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json known.essence |
            jq -se '. == [[{x:1}]]' >/dev/null
    done
done
echo "All assignments agree."
