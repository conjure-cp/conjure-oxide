set -eu
check_default() {
    conjure-oxide -q "$@" solve --number-of-solutions=all --output-format=json catch-two.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x,.y)) == [
            {x:0,y:0,answer:1}, {x:0,y:1,answer:1},
            {x:1,y:0,answer:1}, {x:1,y:1,answer:2}
        ]' >/dev/null
}
check_default --rewriter=baseline
check_default --solver=sat --channelling=uniform
conjure-oxide -q test-solve control.essence
for expander in native via-solver; do
    conjure-oxide -q --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all independent.essence
done
for solver in minion sat; do
    conjure-oxide -q --solver="$solver" solve --output-format=json --number-of-solutions=all aliased-default.essence
done
