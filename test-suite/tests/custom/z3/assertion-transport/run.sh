#!/bin/sh
set -eu

for expander in auto native via-solver via-solver-ac; do
    conjure-oxide -q --solver=z3 --comprehension-expander="$expander" test-solve model.essence
done

# A zero budget reports incomplete search with exit status 2.
status=0
conjure-oxide -q --solver=z3 --solver-timeout=0s solve -n all model.essence || status=$?
test "$status" -eq 2
