#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        solve() {
            conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$1"
        }
        solve input.essence | jq -se '. == [[{"x":1}]]' >/dev/null
        if message=$(solve negative.essence 2>&1); then exit 1; fi
        echo "$message" | grep -q "non-negative"
    done
done
echo "Only x = 1 satisfies both rows. Negative counts are rejected."
