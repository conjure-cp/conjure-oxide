set -eu
tmp=$(mktemp -d)
trap 'rm -f "$tmp/model.essence" "$tmp/trace"; rmdir "$tmp"' EXIT

for rewriter in baseline optimised; do
    for ref in x a b; do
        sed "s/0 in b/0 in $ref/" multiset.essence > "$tmp/model.essence"
        result=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$tmp/model.essence")
        echo "$rewriter $ref"
        printf '%s\n' "$result" | jq -c 'map(.x |= sort) | sort_by(.x)'

        sed "s/(b ::/($ref ::/g" channel.essence > "$tmp/model.essence"
        result=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" --channelling=yes solve -n all --rule-trace "$tmp/trace" --output-format=json "$tmp/model.essence")
        grep -q 'find x#packed_' "$tmp/trace"
        grep -q 'find x#occurrence_' "$tmp/trace"
        printf '%s\n' "$result" | jq -c 'map(.x |= sort)'
    done
done
