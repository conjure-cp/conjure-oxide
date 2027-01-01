#!/bin/sh
set -eu
cd ..
for rewriter in baseline optimised; do
    for model in positive-min positive-max negative-min negative-max sparse-min sparse-max; do
        echo "$rewriter $model"
        conjure-oxide -q --solver=z3 --rewriter="$rewriter" --heuristic=c --channelling=no solve --number-of-solutions=1 "$model.essence"
    done
done
for model in constant alias no-objective compound bv-negative-min bv-sparse-max lia-sparse-min lia-positive-max; do
    echo "$model"
    conjure-oxide -q --solver=z3 --heuristic=c --channelling=no solve --number-of-solutions=1 "$model.essence"
done
echo "parameterised"
conjure-oxide -q --solver=z3 --heuristic=c --channelling=no solve --number-of-solutions=1 parameterised.essence lo.param
echo "unsat"
conjure-oxide -q --solver=z3 --heuristic=c --channelling=no solve --output-format=json unsat.essence
set +e
echo "zero solver timeout"
conjure-oxide -q --solver=z3 --solver-timeout=0s solve positive-min.essence
echo "exit=$?"
echo "unbounded objective"
conjure-oxide -q --solver=z3 solve unbounded.essence
echo "exit=$?"
echo "objective with dominance"
conjure-oxide -q --solver=z3 solve dominance.essence
echo "exit=$?"
