#!/bin/sh
set -eu
for rewriter in baseline optimised; do
    for model in scalar-total tuple-total bool-key nested-key covered covered-catch covered-guarded covered-sum covered-product filtered empty-catch; do
        printf '%s / %s\n' "$rewriter" "$model"
        case "$model" in
            covered-catch) expected='[{"x":1,"y":3},{"x":2,"y":4}]' ;;
            empty-catch) expected='[{"x":1,"y":9},{"x":2,"y":9}]' ;;
            *)
                conjure-oxide -q --rewriter="$rewriter" test-solve "$model.essence" "$model.param"
                continue ;;
        esac
        conjure-oxide -q --rewriter="$rewriter" solve --number-of-solutions=all --output-format=json "$model.essence" "$model.param" |
            jq -se --argjson expected "$expected" 'length == 1 and (.[0] | sort_by(.x)) == $expected' >/dev/null
    done
done
