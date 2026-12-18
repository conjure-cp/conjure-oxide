set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for model in permutations partitions images alternatives; do
        solve "$model.essence" | jq -e '. == [{n:2}]' >/dev/null
    done
    solve universes.essence | jq -e '
        length == 10 and (unique_by(.x,.y) | length) == 10 and all(.n == 2)' >/dev/null
    solve fields.essence | jq -e '
        sort_by(.x,.y) == ([({a:1},{b:false},{b:true}) as $x |
            ({a:2},{b:false},{b:true}) as $y |
            {x:$x,y:$y,n:(if $x == $y then 1 else 2 end)}] | sort_by(.x,.y))' >/dev/null
done
echo "All assignments agree."
