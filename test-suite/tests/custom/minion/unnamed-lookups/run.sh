set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence input.json | jq -e '. == [{x:"U_1"}]' >/dev/null
done
echo "All assignments agree."
