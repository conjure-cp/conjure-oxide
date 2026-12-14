#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
                range(3) as $x | {x:$x,a:(if $x==1 then 1 else -1 end),b:(if $x==1 then 0 else 1 end)}
            ]' >/dev/null
    done
done
echo "All assignments agree."
