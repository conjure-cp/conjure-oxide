set -eu
conjure-oxide -q --comprehension-expander=via-solver-ac solve --output-format=json --number-of-solutions=all model.essence input.param
