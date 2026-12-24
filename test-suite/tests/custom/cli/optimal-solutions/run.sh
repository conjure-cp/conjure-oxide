#!/bin/sh
set -eu
dir=$(mktemp -d)
trap 'rm -f "$dir/pairs.json" "$dir/from-json" "$dir/from-essence" && rmdir "$dir"' EXIT

for solver in minion sat z3; do
    for rewriter in baseline optimised; do
        solve() {
            conjure-oxide -q --solver="$solver" --rewriter="$rewriter" solve "$@"
        }
        solve pairs.essence --output-format=json |
            jq -e 'length == 1 and (.[0] | .x + .y == 5)' >/dev/null

        for n in 2 3 all; do
            solve witness.essence -n "$n" --output-format=json |
                jq -e 'map([.x,.y]) | sort == [[2,3],[3,2]]' >/dev/null
        done

        # Improvements precede all the optima. The first optimum is kept once.
        for n in 1 2 all; do
            solve pairs.essence --keep-intermediate-solutions -n "$n" --output-format=json > "$dir/pairs.json"
            jq -e --arg limit "$n" '
                map(select(.x + .y < 5) | .x + .y) as $earlier |
                map(select(.x + .y == 5) | [.x,.y]) as $best |
                ($earlier == ($earlier | unique)) and
                (map(.x + .y) == ($earlier + ($best | map(5)))) and
                (if $limit == "1" then ($best | length) == 1
                 else ($best | sort) == [[2,3],[3,2]] end)
            ' "$dir/pairs.json" >/dev/null
            jq -r '.[] | [.x,.y] | @tsv' "$dir/pairs.json" > "$dir/from-json"
            solve pairs.essence --keep-intermediate-solutions -n "$n" --output-format=essence |
                awk '/letting x be/ {x=$4} /letting y be/ {print x "\t" $4}' > "$dir/from-essence"
            diff -u "$dir/from-json" "$dir/from-essence"
        done
    done
done
echo 'Optimal pairs and improvements agree in Essence and JSON.'
