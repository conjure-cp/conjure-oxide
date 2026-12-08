#!/bin/sh
set -eu
solution_dir=$(mktemp -d)
solution=$solution_dir/result.solution
trap 'rm -f "$solution"; rmdir "$solution_dir"' EXIT
# Parameters fix one decision, making every positive result a unique solution.
# Conjure's source validator accepts these partial filtered extrema even though
# its refinement currently rejects their zero-divisor bounds.
for rewriter in baseline optimised; do
    for param in x0.param x1.param; do
        for model in filtered direct-catch total; do
            conjure-oxide -q --solver=minion --heuristic=c --comprehension-expander=native --rewriter="$rewriter" solve --number-of-solutions=all --solutions-in-one-file=false "$model.essence" "$param" > "$solution"
            printf '%s %s %s\n' "$rewriter" "$model" "$param"
            sed -n '/^letting /p' "$solution"
            conjure validate-solution --essence="$model.essence" --param="$param" --solution="$solution"
        done
        for model in included-undefined-min included-undefined-max; do
            conjure-oxide -q --solver=minion --heuristic=c --comprehension-expander=native --rewriter="$rewriter" solve --number-of-solutions=all "$model.essence" "$param"
            printf '%s %s %s checked\n' "$rewriter" "$model" "$param"
        done
    done
done
