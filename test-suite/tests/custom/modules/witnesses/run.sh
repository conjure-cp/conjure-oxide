set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

check() {
    model=$1
    expected=$2
    shift 2
    answers=$(conjure-oxide -q --solver "$solver" --rewriter "$rewriter" \
        --rule-trace-aggregates "$tmp/rules" --module-query fold "$@" \
        solve -n all --output-format=json "$model.essence")
    printf '%s\n' "$answers" | jq -e --argjson expected "$expected" \
        'sort_by(.n) == $expected' >/dev/null
}
for rewriter in baseline optimised; do
    for solver in minion sat z3; do
        # Only a=5 has two optimal pairs. Two feasible pairs do not suffice.
        check pairs '[{"a":5}]'
        grep -q ' module_lower_bound$' "$tmp/rules"
        # At n=1 there are three pairs, all with the same x.
        check project '[{"n":2},{"n":3}]'
        grep -q ' module_lower_bound$' "$tmp/rules"
        check hidden '[]'
        check negated '[{"n":0},{"n":1}]'
        if grep -q ' module_lower_bound$' "$tmp/rules"; then exit 1; fi

        # Use witnesses for the first call and an exact table for the second.
        check mixed '[{"n":3}]' --module-query 8:11=separate
        grep -q ' module_lower_bound$' "$tmp/rules"
    done
done
echo 'Witnesses distinguish projected optima and preserve exact counts.'
