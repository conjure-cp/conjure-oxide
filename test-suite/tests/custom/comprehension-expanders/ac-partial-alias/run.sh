# This branch rejects the partial alias instead of emitting an invalid zero.
conjure-oxide -q --comprehension-expander=via-solver-ac solve --output-format=json --number-of-solutions=all model.essence
printf 'exit=%s\n' "$?"
