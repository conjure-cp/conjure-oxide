for model in function mset relation sequence function-zero mset-zero relation-zero sequence-zero relation-arity; do
    conjure-oxide -q --parser=tree-sitter --comprehension-expander=native solve "$model.essence"
done
