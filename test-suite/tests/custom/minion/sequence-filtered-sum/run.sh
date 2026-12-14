#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.s,.x) == [
                [[],[1],[2]][] as $s | [false,true][] as $x |
                {s:$s,x:$x,z:(if $x then ($s[0] // 0) else 0 end)}
            ])' >/dev/null
    done
done
echo "All assignments agree."
