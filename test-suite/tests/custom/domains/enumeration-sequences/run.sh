set -eu
conjure-oxide -q --comprehension-expander=native test-solve sequence.essence
conjure-oxide -q --comprehension-expander=native test-solve guarded-supported.essence
