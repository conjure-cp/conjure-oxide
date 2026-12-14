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
echo 'Matrix lengths checked.'
