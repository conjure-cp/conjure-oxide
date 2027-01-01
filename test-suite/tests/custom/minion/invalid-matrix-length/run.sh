#!/bin/sh
set -eu
reject() {
    if error=$(conjure-oxide -q --solver=minion solve "$@" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    echo "$error" | grep -q 'matrix literal'
}
reject short.essence
reject long.essence
reject param.essence n.param
for model in table negative-table; do
    if error=$(conjure-oxide -q --solver=minion solve "$model.essence" table.param 2>&1); then
        echo "Accepted $model"
        exit 1
    fi
    echo "$error" | grep -q 'Expected 1 entries per table row, got 2'
done
if error=$(conjure-oxide -q --solver=minion solve depth.essence 2>&1); then
    echo 'Accepted an excessive flatten depth'
    exit 1
fi
echo "$error" | grep -q 'flatten depth 1 requires at least 2 axes'
echo 'Matrix lengths checked.'
