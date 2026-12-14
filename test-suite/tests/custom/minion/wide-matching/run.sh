#!/bin/sh
set -eu
model=$(mktemp)
trap 'rm -f "$model"' EXIT
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve --no-run-solver \
        --save-solver-input-file "$model" input.essence >/dev/null
    if grep -Eq 'gacalldiff\(|gcc(weak)?\(' "$model"; then
        echo "This propagator would allocate a graph spanning over two billion values." >&2
        exit 1
    fi
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
            {x:-2147483648,a:false,b:false,c:true},
            {x:-2147483647,a:true,b:true,c:false}
        ]' >/dev/null
done
echo "All assignments agree."
