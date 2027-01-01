set -eu
for expander in auto native; do
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json mset.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json nested-set.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json nested-function-relation.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json overlapping-function.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json negative-set.essence
done
