set -eu
for solver in minion sat; do
    for rewriter in baseline optimised; do
        for model in guarded negative supported collection; do
            echo "$solver $rewriter $model"
            conjure-oxide -q --solver="$solver" --rewriter="$rewriter" solve "$model.essence"
        done
    done
done

conjure-oxide -q --solver=minion --comprehension-expander=native solve parameterised.essence limit.param
