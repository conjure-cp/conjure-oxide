#!/bin/sh
set -eu
for param in one two three; do
    for expander in auto native; do
        echo "$param $expander"
        conjure-oxide -q --comprehension-expander="$expander" test-solve input.essence "$param.param"
    done
done
