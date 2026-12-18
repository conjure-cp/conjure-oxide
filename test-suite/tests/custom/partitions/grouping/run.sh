#!/bin/sh
set -eu

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for repr in packed occurrence; do
    sed "s/numParts/representation $repr, numParts/" model.essence > "$tmp/model.essence"
    conjure-oxide -q solve "$tmp/model.essence" --comprehension-expander native \
        --output-format=json -n all > "$tmp/solutions.json"
    jq -e '
        (length == 48) and
        ([.[] | [(.p | map(sort) | sort), (.s | sort)]] | unique | length == 48) and
        all(.[]; . as $sol |
            any(.p[]; ($sol.s - .) == []) as $same |
            (.t == $same) and (.a == (($same | not) and ((.s - [2,3,4]) == []))) and
            (.pair == any(.p[]; ([2,4] - .) == [])) and .triple and .empty and (.outside | not))
    ' "$tmp/solutions.json" > /dev/null
    sed "s/numParts/representation $repr, numParts/" empty.essence > "$tmp/empty.essence"
    conjure-oxide -q solve "$tmp/empty.essence" --comprehension-expander native \
        --output-format=json -n all > "$tmp/empty.json"
    jq -e 'sort_by(.s) == [
        {p: [], s: [], a: true, t: false},
        {p: [], s: [1], a: false, t: false}
    ]' "$tmp/empty.json" > /dev/null
    echo "$repr passed"
done
