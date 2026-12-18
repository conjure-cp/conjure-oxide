#!/bin/sh
set -eu

for model in model symbolic; do
    output=$(conjure-oxide pretty "$model.essence" --output-format=expression-domains)
    printf '%s\n' "$output" | sed 's/[[:blank:]]*$//'
done
