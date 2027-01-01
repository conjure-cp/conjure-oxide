#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q solve --solver=minion --rewriter="$rw" -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort) == ([
            {n:0},{n:1},{b:false},{b:true}
        ] | map({v:., a:(if .n == 0 then 7 else 6 end), z:(.n == 0)}) | sort)' >/dev/null
done
echo "Only n=0 has an image."
