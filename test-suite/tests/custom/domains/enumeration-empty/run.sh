set -eu
for expander in auto native; do
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all empty-large-sources.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all empty-sources.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all conflicting-mset.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all huge-empty-sequence.essence
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all negative-sequence.essence
done
