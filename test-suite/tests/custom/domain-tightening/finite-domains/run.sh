set -eu
for model in right left unbounded-auxiliary antecedent set named quant comp mset seq; do
    if diagnostic=$(conjure-oxide -q solve --no-run-solver "$model.essence" 2>&1); then
        exit 1
    fi
    printf '%s\n' "$diagnostic" | grep -E 'Cannot establish a finite domain|Generator domain must be finite'
done

for solver in minion sat z3; do
    for model in min max minexpr auxok; do
        echo "$solver $model"
        conjure-oxide -q --solver "$solver" solve --output-format=json "$model.essence" |
            jq -ce 'if length == 1 then (.[0] | .y // .x) else error("expected one solution") end'
    done
done
