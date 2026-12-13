set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for model in components packed; do
        solve "$model.essence" | jq -e '
            sort_by(.x) == [{x:{b:false},y:{b:false}},{x:{b:true},y:{b:true}}]' >/dev/null
    done
done
echo "All assignments agree."
