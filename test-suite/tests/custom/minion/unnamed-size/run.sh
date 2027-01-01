set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence one.param | jq -e '. == [{"a":1}]' >/dev/null
    solve input.essence two.param | jq -e '. == [{"a":2}]' >/dev/null
    if solve input.essence zero.param >/dev/null 2>&1; then exit 1; fi
    solve distinct.essence two.param 2>&1 | grep -q "Cannot compare different types"
done
echo "All assignments agree."
