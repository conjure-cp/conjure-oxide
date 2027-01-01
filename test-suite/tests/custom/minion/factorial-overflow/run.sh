set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve boundary.essence | jq -e '. == [{x:true}]' >/dev/null
    for model in literal quantified objective parameter; do
        set -- "$model.essence"
        if [ "$model" = parameter ]; then set -- "$@" input.param; fi
        if error=$(solve "$@" 2>&1); then exit 1; fi
        echo "$error" | grep -q '13! exceeds the 32-bit integer range'
    done
done
echo "All assignments agree."
