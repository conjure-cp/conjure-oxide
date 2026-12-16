#!/bin/sh
set -eu
reject() {
    if output=$(conjure-oxide -q --solver=minion solve "$@" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    echo "$output" | grep -q 'matrix rows'
    echo "$output" | grep -q 'nested sequences'
}
for model in dependent guard decision cells literal alias sliced filtered-slice nested-source nested-letting nested-body nested-guard; do
    reject "$model.essence"
done
reject param.essence two.param
echo 'Checked generated matrix rows.'
