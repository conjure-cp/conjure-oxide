#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x,.i) == [(false,true) as $x | (0,1) as $i |
                ($i==0 or ($x|not)) as $v |
                {x:$x,i:$i,a:($v|not),b:($v|not),s:$v,t:$v}])' >/dev/null
    done
done
echo "All assignments agree."
