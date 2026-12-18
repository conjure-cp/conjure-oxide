#!/bin/sh
set -eu
check_error() {
    if output=$(conjure-oxide -q --solver=minion solve "$1.essence" 2>&1); then
        echo "Accepted $1"
        exit 1
    fi
    printf '%s\n' "$output" | grep -F "$2" >/dev/null
}
check_error function 'maps key `0` to different images'
check_error permutation 'repeats point `1`'
echo "Both conflicts diagnosed."
