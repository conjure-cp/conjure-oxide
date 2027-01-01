set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve empty.essence | jq -e '. == [{x:[],y:[]}]' >/dev/null
    for model in set mset relation function; do
        solve "$model.essence" | jq -e '. == []' >/dev/null
    done
done
echo "All assignments agree."
