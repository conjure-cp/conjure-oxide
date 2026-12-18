set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence | jq -e '
        sort_by(.x) == ([[],[0],[0,0],[0,1],[1],[1,0],[1,1]] |
        map({x:., a:(. < [1,0]), b:(. >= [1])}))' >/dev/null
done
echo "All assignments agree."
