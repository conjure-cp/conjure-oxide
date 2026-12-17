#!/bin/sh
set -eu

for rewriter in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        for model in alias-chain partial-image disjoint-image; do
            printf '%s / %s / %s\n' "$rewriter" "$expander" "$model"
            case "$model" in
                alias-chain) expected='[{"x":0,"answer":7},{"x":1,"answer":7}]' ;;
                partial-image) expected='[{"x":1,"answer":3},{"x":2,"answer":9}]' ;;
                disjoint-image) expected='[{"x":2,"answer":9},{"x":3,"answer":9}]' ;;
            esac
            conjure-oxide -q --solver=minion --rewriter="$rewriter" --comprehension-expander="$expander" \
                solve --number-of-solutions=all --output-format=json "$model.essence" |
                jq -se --argjson expected "$expected" 'length == 1 and (.[0] | sort_by(.x)) == $expected' >/dev/null
        done
    done
done
