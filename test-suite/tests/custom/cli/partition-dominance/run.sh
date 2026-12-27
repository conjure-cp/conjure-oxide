#!/bin/sh
set -eu
for solver in minion sat z3; do
    for rewriter in baseline optimised; do
        for limit in 1 2 all; do
            # There are two solutions with two parts. They differ only in x.
            conjure-oxide -q --solver="$solver" --rewriter="$rewriter" \
                solve -n "$limit" --output-format=json input.essence |
                jq -se --arg limit "$limit" '
                    length == 1 and (.[0] |
                        all(.[]; (.p | sort) == [[0],[1]]) and
                        (if $limit == "1" then length == 1
                         else (map(.x) | sort) == [false,true] end))
                ' >/dev/null
        done
    done
done
echo 'Both assignments with two parts are non-dominated.'
