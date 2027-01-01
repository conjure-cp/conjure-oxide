#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x) == [
                {x:0,f:{"0":1},n:1,b:false}, {x:1,f:{"0":1,"1":1},n:2,b:true}
            ])' >/dev/null
    done
done
echo "All assignments agree."
