#!/bin/sh
set -eu
file=$(mktemp -d)
trap 'rm -f "$file/printed.essence" "$file/reprinted.essence" && rmdir "$file"' EXIT
for model in *.essence; do
    conjure-oxide -q pretty "$model" > "$file/printed.essence"
    conjure-oxide -q pretty "$file/printed.essence" > "$file/reprinted.essence"
    diff -u "$file/printed.essence" "$file/reprinted.essence"
    for rw in baseline optimised; do
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$file/printed.essence" |
            jq -se 'length == 1 and (.[0] | . == [{r:[[0,1]]}])' >/dev/null
    done
done
echo "All assignments agree."
