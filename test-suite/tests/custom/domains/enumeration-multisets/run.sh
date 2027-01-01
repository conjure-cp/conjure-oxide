set -eu
conjure-oxide -q --comprehension-expander=native test-solve mset.essence
conjure-oxide -q --comprehension-expander=native test-solve set-of-msets.essence
