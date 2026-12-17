set -eu
for model in sum product total empty alias; do
    for rewriter in optimised baseline; do
        for expander in native via-solver via-solver-ac; do
            echo "$model $rewriter $expander"
            result=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all "$model.essence")
            printf '%s\n' "$result" | jq -c .
        done
    done
done
