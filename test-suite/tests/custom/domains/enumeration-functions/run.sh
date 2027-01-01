set -eu
conjure-oxide -q --comprehension-expander=native test-solve function.essence
conjure-oxide -q --comprehension-expander=native test-solve guarded-function.essence
conjure-oxide -q --comprehension-expander=native test-solve literal-functions.essence
conjure-oxide -q --comprehension-expander=native test-solve literal-function-images.essence
