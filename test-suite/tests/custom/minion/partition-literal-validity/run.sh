#!/bin/sh
set -eu
reject() {
    if error=$(conjure-oxide -q --solver=minion solve "$@" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    echo "$error" | grep -q 'partition literal'
}
reject empty.essence
reject overlap.essence
reject given.essence n.param
reject generated.essence
conjure-oxide -q --solver=minion solve --output-format json -n all valid.essence | jq -e '. == [{"x":1}]' >/dev/null
echo 'Checked partition parts.'
