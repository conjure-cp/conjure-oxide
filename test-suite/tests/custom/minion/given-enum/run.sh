set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for file in input.param input.json; do
        solve input.essence "$file" | jq -e '. == [{i:"Alpha",x:"Red"}]' >/dev/null
        solve grouped.essence "$file" | jq -e '. == [{i:"Alpha",x:"Red"}]' >/dev/null
    done
    solve only.essence only.param | jq -e 'sort_by(.c) == [
        {c:"A",n:2},{c:"B",n:2},{c:"Cyan",n:2}
    ]' >/dev/null
    if error=$(solve only.essence 2>&1); then exit 1; fi
    echo "$error" | grep -q 'enum'
    if error=$(solve input.essence bad.json 2>&1); then exit 1; fi
    echo "$error" | grep -q 'A'
done
echo "All assignments agree."
