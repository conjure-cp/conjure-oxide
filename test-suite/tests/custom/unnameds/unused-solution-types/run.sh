#!/bin/sh
set -eu
trap 'rm -f solution.solution' EXIT
# Each satisfiable model has one solution; validate exactly the captured output.
for model in count-only unused two-carriers empty-collection used; do
    conjure-oxide -q --solver=minion solve --number-of-solutions=all --solutions-in-one-file=false "$model.essence" > solution.solution
    cat solution.solution
    conjure validate-solution --essence="$model.essence" --solution=solution.solution
done
# An unsatisfiable model must not emit standalone type declarations.
conjure-oxide -q --solver=minion solve --number-of-solutions=all unsat.essence
