#!/bin/sh
set -eu

reject() {
    if error=$(conjure-oxide -q --solver=minion solve "$@" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    echo "$error" | grep -q 'matrix rows have different index domains'
}
reject short.essence
reject slice.essence
reject shift.essence
reject alias.essence
reject param.essence n.param
echo 'Rejected inconsistent matrix rows.'
