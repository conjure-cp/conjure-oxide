#!/bin/sh
set -eu
for param in one two three; do
    for parser in tree-sitter via-conjure; do
        echo "$param $parser"
        conjure-oxide -q --parser="$parser" test-solve input.essence "$param.param"
    done
done
