#!/bin/sh
set -eu

for model in *.essence; do
    domains=$(conjure-oxide -q pretty --output-format=expression-domains "$model")
    printf '%s\n' "$model"
    printf '%s\n' "$domains" | sed -n 's/^ *__[0-9][0-9]* : \(tuple .*\)$/\1/p' | sort -u
done
