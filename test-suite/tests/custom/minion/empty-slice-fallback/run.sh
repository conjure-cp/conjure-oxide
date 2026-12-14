#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.i) == [{i:0,m:[],z:-1}, {i:1,m:[],z:-1}])' >/dev/null
done
echo "Every row index selects the fallback."
