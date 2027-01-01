set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve packed.essence | jq -e '
        length == 16 and (unique|length) == 16 and all(.t[.i-1][1])' >/dev/null
    solve record.essence | jq -e '
        length == 16 and (unique|length) == 16 and all(.t[.i-1].b)' >/dev/null
    for m in variant.essence variant-packed.essence; do
        solve "$m" | jq -e '
            length == 8 and (unique|length) == 8 and all(.t[.i-1] == {b:true})' >/dev/null
    done
done
echo "All assignments agree."
