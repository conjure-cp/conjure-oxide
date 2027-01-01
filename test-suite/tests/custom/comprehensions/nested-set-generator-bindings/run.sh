#!/bin/sh
set -eu
for model in nested flat empty shadow; do
    for solver in minion sat z3; do
        echo "$model $solver"
        conjure-oxide -q --solver="$solver" test-solve "$model.essence"
    done
done
