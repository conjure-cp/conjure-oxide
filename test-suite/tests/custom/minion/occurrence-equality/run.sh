#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
            {x:0, exact:false, present:false, absent:true},
            {x:1, exact:true, present:true, absent:false}
        ]' >/dev/null
done
echo "All assignments agree."
