#!/bin/sh
set -eu
for model in alias-chain partial-image; do
    echo "$model"
    status=0
    conjure-oxide -q --solver=minion solve --number-of-solutions=all "$model.essence" || status=$?
    echo "exit=$status"
    test "$status" -eq 2
done
