#!/bin/sh
set -eu

reject() {
    if message=$(conjure-oxide -q solve "$@" 2>&1); then
        echo "Accepted invalid function in $1" >&2
        exit 1
    fi
    printf '%s\n' "$message" | grep -o 'function literal maps key .* to different images'
}

reject unguarded.essence
reject guarded.essence
reject unused.essence
reject parameter.essence colliding.param

for rewriter in baseline optimised; do
    conjure-oxide -q --rewriter="$rewriter" solve --output-format=json lookup.essence
    conjure-oxide -q --rewriter="$rewriter" solve --output-format=json parameter.essence distinct.param
done
