#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | map(.p |= (map(sort) | sort)) | sort_by(.p) == [
                {p:[[1],[2]],n:1}, {p:[[1,2]],n:2}
            ])' >/dev/null
    done
done
echo "All assignments agree."
