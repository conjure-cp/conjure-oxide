#!/bin/sh
set -u
for model in product-bv sum-bv; do
    echo "$model"
    conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve --number-of-solutions=all "$model.essence"
    echo "exit: $?"
done
echo "mixed"
conjure-oxide -q --solver=z3 --heuristic=c --channelling=no solve mixed.essence
echo "exit: $?"
echo "automatic bv"
conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve product-plain.essence
echo "exit: $?"
for model in product-lia small-bv small-lia; do
    echo "$model"
    conjure-oxide -q --solver=z3 --heuristic=f --channelling=uniform solve --number-of-solutions=all "$model.essence"
    echo "exit: $?"
done
