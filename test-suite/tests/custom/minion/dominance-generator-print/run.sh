#!/bin/sh
set -eu
dir=$(mktemp -d)
trap 'rm -f "$dir/printed.essence" && rmdir "$dir"' EXIT
check() {
    conjure-oxide -q pretty "$1" > "$dir/printed.essence"
    for rw in baseline optimised; do
        for model in "$1" "$dir/printed.essence"; do
            conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$model" |
                jq -se --argjson expected "$2" 'length == 1 and (.[0] | sort) == $expected' >/dev/null
        done
    done
}
check input.essence '[{"x":1}]'
check matrix.essence '[{"m":[1,0]},{"m":[1,1]}]'
check local.essence '[{"x":2}]'
grep -Fq 'sum([ v | i : int(1..2), letting v be product([i,x;' "$dir/printed.essence"
grep -Fq 'sum([ v | i : int(1..2), letting v be product([i,fromSolution(x);' "$dir/printed.essence"
echo "All assignments agree."
