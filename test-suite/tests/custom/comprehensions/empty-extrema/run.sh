#!/bin/sh
set -eu
for solver in minion sat; do
    for model in min-catch max-catch min-nested max-nested min-constant-catch max-constant-catch; do
        printf '%s / %s\n' "$solver" "$model"
        case "$model" in
            min-catch) expected='[{"p":0,"answer":1},{"p":1,"answer":7}]' ;;
            max-catch) expected='[{"p":0,"answer":2},{"p":1,"answer":7}]' ;;
            *-constant-catch) expected='[{"answer":7}]' ;;
            *-nested)
                conjure-oxide -q --solver="$solver" test-solve "$model.essence"
                continue ;;
        esac
        conjure-oxide -q --solver="$solver" solve --number-of-solutions=all --output-format=json "$model.essence" |
            jq -se --argjson expected "$expected" 'length == 1 and (.[0] | sort_by(.p)) == $expected' >/dev/null
    done
done
for expander in native via-solver; do
    conjure-oxide -q --comprehension-expander="$expander" solve --number-of-solutions=all --output-format=json dependent.essence
done
