#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | map(.p |= (map(sort) | sort)) | sort_by(.p,.x) == [
                [[[false],[true]],[[false,true]]][] as $p | [false,true][] as $x |
                {p:$p,x:$x,a:true,b:($x or ($p|length)==1),c:($x and ($p|length)==2)}
            ])' >/dev/null
    done
done
echo "All assignments agree."
