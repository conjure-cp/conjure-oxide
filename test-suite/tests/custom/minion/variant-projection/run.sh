set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for rep in components packed; do
        solve "$rep.essence" | jq -e 'sort_by(.v) == [
            {v:{A:false},a:-1},{v:{A:true},a:-1},{v:{B:0},a:0},{v:{B:1},a:1}
        ]' >/dev/null
    done
done
echo "All assignments agree."
