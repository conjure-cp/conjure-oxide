set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    if error=$(solve repeat.essence 2>&1); then exit 1; fi
    echo "$error" | grep -q 'Duplicate branching expression'
    if error=$(solve auxiliary.essence 2>&1); then exit 1; fi
    echo "$error" | grep -q 'findAux'
    solve input.essence | jq -e 'sort_by(.x,.y) == [
        (false,true) as $x | (false,true) as $y |
        {x:$x, y:$y, a:($x==$y), b:($x==$y)}
    ]' >/dev/null
done
echo "All assignments agree."
