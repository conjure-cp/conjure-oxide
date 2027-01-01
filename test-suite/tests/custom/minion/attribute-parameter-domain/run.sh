#!/bin/sh
set -eu

for rw in baseline optimised; do
    for param in input.param input.json; do
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence "$param" |
            jq -se '. == [[{t:false,s:false,b:false,a:false}]]' >/dev/null
    done
done
echo "The predicates use the declared domains."
