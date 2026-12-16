#!/bin/sh
set -eu
for model in partial named find bool cell flag; do
    if error=$(conjure-oxide -q --solver=minion solve "$model.essence" 2>&1); then
        echo "Accepted $model"
        exit 1
    fi
    echo "$error" | grep -q 'expects a one-dimensional matrix'
done
echo 'Rejected aggregates of rows.'
