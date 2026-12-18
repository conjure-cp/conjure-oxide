set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence | jq -e '
        sort_by(.x,.y) == ([({a:1},{b:false},{b:true}) as $x |
            ({a:2},{b:false},{b:true}) as $y |
            {x:$x,y:$y,n:(if $x==$y then 1 else 2 end)}] | sort_by(.x,.y))' >/dev/null
done
echo "All assignments agree."
