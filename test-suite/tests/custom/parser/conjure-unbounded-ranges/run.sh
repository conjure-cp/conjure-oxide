#!/bin/sh
set -eu

check_values() {
    model=$1
    shift
    for param do
        conjure-oxide -q --solver=minion test-solve "$model.essence" "$param.param"
    done
}

check_values lower minus-two minus-one zero one
check_values upper minus-two minus-one zero
check_values open minus-two minus-one zero one
check_values bare minus-two minus-one zero one
check_values mixed minus-three minus-two zero two three

check_invalid() {
    if conjure-oxide -q solve "$1.essence" "$2.param"; then
        echo "Unexpectedly accepted $2.param for $1.essence" >&2
        exit 1
    fi
}

check_invalid lower minus-three
check_invalid upper one
check_invalid mixed minus-one
check_invalid mixed one
