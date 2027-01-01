#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --channelling=yes --rewriter="$rw" -h r --seed 7 \
        solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map(.s |= (map(sort) | sort)) | sort) ==
            ([ range(4) as $i | [[],[0],[0,1],[1]] | del(.[$i]) ] | map({s:.,z:(map(length) | add)}) | sort)' >/dev/null
done
echo 'All assignments agree.'
