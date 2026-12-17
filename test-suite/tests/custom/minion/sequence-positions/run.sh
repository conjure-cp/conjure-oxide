#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.s) == [
                [[],[0],[0,0],[0,1],[1],[1,0],[1,1]][] as $s |
                {s:$s,d:($s|length),r:($s|unique|length),
                 p:($s|map(select(.==1))|length),i:(if ($s|length)==2 then 1 else 0 end)}
            ])' >/dev/null
    done
done
echo "All assignments agree."
