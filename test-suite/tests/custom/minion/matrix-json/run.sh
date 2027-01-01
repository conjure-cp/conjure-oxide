set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for input in array.json object.json; do
        solve axes.essence "$input" | jq -e '. == [{
            x:[1,4], y:{"false":3,"true":2}, z:{"2":4,"10":1}
        }]' >/dev/null
    done
    if error=$(solve wrong.essence wrong.json 2>&1); then exit 1; fi
    echo "$error" | grep -q 'matrix'
done
echo "All assignments agree."
