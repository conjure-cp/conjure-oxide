#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve --output-format=json sum.essence |
        jq -se '. == [[{m:{"false":1,"true":1}}]]' >/dev/null
    conjure-oxide -q --solver=minion --rewriter="$rw" solve --output-format=json product.essence |
        jq -se 'length == 1 and (.[0] | length == 1 and (.[0].m | .["2"] * .["4"] == -1))' >/dev/null
    if output=$(conjure-oxide -q --solver=minion --rewriter="$rw" solve matrix.essence 2>&1); then
        exit 1
    fi
    printf '%s\n' "$output" | grep -Fq 'Minion requires a scalar objective'
done
echo 'Both optima agree.'
