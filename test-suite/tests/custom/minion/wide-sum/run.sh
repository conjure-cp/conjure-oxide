set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence | jq -e 'sort == ([
        (0,1) as $x | (0,1) as $y | {x:$x,y:$y,a:true,b:false}
    ] | sort)' >/dev/null
done
echo "All assignments agree."
