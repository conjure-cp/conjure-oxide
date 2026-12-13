set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence | jq -e 'sort_by(.x) == [{x:[],y:[]},{x:[[1,2]],y:[[1,2]]}]' >/dev/null
done
echo "All assignments agree."
