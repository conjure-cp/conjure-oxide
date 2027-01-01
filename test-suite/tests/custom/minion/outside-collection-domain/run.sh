#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.s,.m,.r) == [
                [[],[1]][] as $s | [[],[1]][] as $m |
                [[],[[1,false]],[[1,false],[1,true]],[[1,true]]][] as $r |
                {s:$s,m:$m,r:$r,a:true,b:false,c:false}
            ])' >/dev/null
    done
done
echo "All assignments agree."
