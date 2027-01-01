set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for file in array.json object.json; do
        solve input.essence "$file" | jq -e '. == [{x:2}]' >/dev/null
    done
    for file in gap.json zero.json repeated.json; do
        if error=$(solve input.essence "$file" 2>&1); then exit 1; fi
        echo "$error" | grep -q 'sequence index'
    done
    if error=$(solve input.essence extra.json 2>&1); then exit 1; fi
    echo "$error" | grep -q 'unknown record field `b`'
done
echo "All assignments agree."
