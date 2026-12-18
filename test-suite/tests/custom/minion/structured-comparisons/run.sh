set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for model in set mset; do
        solve "$model.essence" | jq -e 'sort_by(.x) == [{x:[],y:[1]},{x:[1],y:[]}]' >/dev/null
    done
    solve function.essence | jq -e 'sort_by(.x) == [{x:{},y:{}},{x:{"1":1},y:{"1":1}}]' >/dev/null
    solve relation.essence | jq -e 'sort_by(.x) == [{x:[],y:[]},{x:[[1,1]],y:[[1,1]]}]' >/dev/null
done
echo "All assignments agree."
