#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x) == [{x:0,a:0,b:0,z:true}, {x:1,a:1,b:1,z:false}])' >/dev/null
done
echo "Only the exception can occur twice."
