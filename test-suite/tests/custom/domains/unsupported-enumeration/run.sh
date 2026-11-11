set -eu
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve function.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve mset.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve relation.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve jective-sequence.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve guarded-function.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve bounded-sequence.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve bounded-set.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve function-reference.essence
conjure-oxide -q --parser=tree-sitter --comprehension-expander=native test-solve guarded-supported.essence
