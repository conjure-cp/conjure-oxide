#!/bin/sh
set -eu

model=../../exhaustive/smt/matrix/reconstructed-index-domains/input.essence
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
conjure-oxide -q --solver=z3 --heuristic=c solve --number-of-solutions=1 --output="$scratch/out.solution" "$model" >/dev/null
conjure validate-solution --essence="$model" --solution="$scratch/out.solution"
echo 'Conjure validated the Z3 solution'
