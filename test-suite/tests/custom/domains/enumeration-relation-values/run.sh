set -eu
for model in reflexive irreflexive symmetric antisymmetric left-total right-total; do
    conjure-oxide -q --comprehension-expander=native test-solve "$model.essence"
done
