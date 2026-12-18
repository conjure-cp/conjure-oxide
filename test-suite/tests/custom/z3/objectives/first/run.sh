#!/bin/sh
set -eu
cd ..
for rewriter in baseline optimised; do
    for model in positive-min positive-max negative-min negative-max sparse-min sparse-max; do
        echo "$rewriter $model"
        conjure-oxide -q --solver=z3 --rewriter="$rewriter" --heuristic=f --channelling=uniform solve --number-of-solutions=1 "$model.essence"
    done
done
for model in constant alias no-objective compound bv-negative-min bv-sparse-max lia-sparse-min lia-positive-max; do
    echo "$model"
    conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve --number-of-solutions=1 "$model.essence"
done
echo "parameterised"
conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve --number-of-solutions=1 parameterised.essence lo.param
echo "unsat"
conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve --output-format=json unsat.essence
