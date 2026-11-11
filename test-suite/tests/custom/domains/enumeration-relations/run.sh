set -eu
for parser in tree-sitter via-conjure; do
    conjure-oxide -q --parser="$parser" --comprehension-expander=native test-solve relation.essence
done
