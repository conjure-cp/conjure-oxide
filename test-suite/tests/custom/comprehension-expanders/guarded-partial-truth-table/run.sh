set -eu
conjure-oxide -q test-solve control.essence
for expander in native via-solver; do
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all independent.essence
done
