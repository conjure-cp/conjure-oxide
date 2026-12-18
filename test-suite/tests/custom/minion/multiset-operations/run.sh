set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence | jq -e '
        (map(.x |= sort) | sort_by(.x)) ==
        ([[],[0],[0,0],[0,1],[1],[1,1]] | map(
            (map(select(.==1)) | length) as $ones |
            ([$ones,1] | min) as $common |
            {x:., u:(length+2), d:(length-$common), i:$common,
             s:(unique|length), g:($ones+1)}))' >/dev/null
done
echo "All assignments agree."
