#!/bin/sh
set -eu

if output=$(conjure-oxide -q --solver=minion solve input.essence 2>&1); then
    exit 1
fi
for error in 'size expects a collection' 'minSize expects two arguments' \
             'maxSize expects an integer bound' 'maxOccur expects a multiset' \
             'injective expects one argument'; do
    printf '%s\n' "$output" | grep -Fq "$error"
done
echo "Invalid attribute predicates are rejected."
