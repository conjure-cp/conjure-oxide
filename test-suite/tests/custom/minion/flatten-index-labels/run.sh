#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort) == ([
                (false,true) as $a | (false,true) as $b |
                (false,true) as $c | (false,true) as $d |
                {m:{"false":{"-2":$a,"3":$b},"true":{"-2":$c,"3":$d}},
                 x:([$a,$b,$c,$d] | map(select(.)) | length), first:$a, last:$d}
            ] | sort)' >/dev/null
    done
done
echo "Flattening uses the original labels."
