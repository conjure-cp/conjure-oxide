set -eu
conjure-oxide -q --rewriter=baseline test-solve catch-two.essence
conjure-oxide -q --solver=sat --channelling=uniform test-solve catch-two.essence
conjure-oxide -q test-solve control.essence
for expander in native via-solver; do
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all independent.essence
done
for solver in minion sat; do
    conjure-oxide -q --solver="$solver" solve --output-format=json --number-of-solutions=all aliased-default.essence
done
