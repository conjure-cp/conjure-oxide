set -eu
tmp=$(mktemp -d)
trap 'rm -f "$tmp/model.essence"; rmdir "$tmp"' EXIT

for rewriter in baseline optimised; do
    for rep in components packed; do
        solve() {
            sed "s/REP/$rep/" "$1" > "$tmp/model.essence"
            conjure-oxide -q --rewriter="$rewriter" --solver=minion solve -n all --output-format=json "$tmp/model.essence"
        }
        solve input.essence | jq -es 'length == 1 and (.[0] | sort_by(.r)) ==
            [{r:{B:1}},{r:{B:2}},{r:{D:[]}}]' >/dev/null
        solve empty.essence | jq -es '. == [[]]' >/dev/null
    done
done
echo "Both representations agree."
