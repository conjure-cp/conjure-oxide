#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x,.b) == [
            {x:0,b:false,z:4}, {x:0,b:true,z:4},
            {x:1,b:false,z:1}, {x:1,b:true,z:2}
        ])' >/dev/null
done
echo "All assignments agree."
