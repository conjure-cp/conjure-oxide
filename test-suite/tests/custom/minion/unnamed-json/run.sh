set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve out.essence | jq -e 'sort_by(.x) == [
        ("U_1","U_2") as $x | {x:$x,m:{U_1:1,U_2:1},f:{U_1:1,U_2:1}}
    ]' >/dev/null
    solve in.essence in.json | jq -e '. == [{y:"U_1"}]' >/dev/null
    for file in other.json outside.json; do
        if error=$(solve in.essence "$file" 2>&1); then exit 1; fi
        echo "$error" | grep -q 'U'
    done
done
echo "All assignments agree."
