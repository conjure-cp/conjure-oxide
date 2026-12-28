#!/bin/sh
set -eu
for solver in minion sat z3; do
    for model in model.essence reordered.essence; do
        conjure-oxide --solver "$solver" solve "$model" empty.param --number-of-solutions=all
        echo "$solver $model checked"
    done
done
