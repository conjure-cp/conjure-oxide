set -eu
for parser in tree-sitter via-conjure; do
    conjure-oxide -q --parser="$parser" --comprehension-expander=native test-solve function.essence
done
conjure-oxide -q --comprehension-expander=native test-solve guarded-function.essence
conjure-oxide -q --comprehension-expander=native test-solve literal-functions.essence
conjure-oxide -q --comprehension-expander=native test-solve literal-function-images.essence
