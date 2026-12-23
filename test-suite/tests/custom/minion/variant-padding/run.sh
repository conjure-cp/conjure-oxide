set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    # The nested sets overlap in one element, but each needs two.
    for model in components packed nested-components nested-packed; do
        solve "$model.essence" | jq -es '
            length == 1 and (.[0] | sort_by(.x)) ==
            [{x:{b:false},y:{b:false}},{x:{b:true},y:{b:true}}]' >/dev/null
    done
    # A compatible set alternative can still be made finite.
    solve compatible.essence | jq -es '
        length == 1 and (.[0] | sort_by(.x)) ==
        [{x:{a:[1,2]},y:{a:[1,2]}},{x:{b:false},y:{b:false}},{x:{b:true},y:{b:true}}]' >/dev/null
done
echo "All assignments agree."
