#!/bin/sh
set -eu
for threshold in 0 10; do
    conjure-oxide -q solve --solver=minion -n all --output-format=json \
        --minion-discrete-threshold="$threshold" input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.a,.x)) == [
            range(2) as $a | range(-2147483648;-2147483646) as $x | {a:$a,x:$x}
        ]' >/dev/null
done
echo "Both domain layouts agree."
