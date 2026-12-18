set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve known.essence known.param | jq -e '. == [{a:24,b:6,c:10}]' >/dev/null
    solve negative.essence | jq -e '. == [{a:7}]' >/dev/null
    for model in input.essence alias.essence; do
        if error=$(solve "$model" 2>&1); then exit 1; fi
        echo "$error" | grep -q 'factorial requires a known integer'
    done
done
echo "All assignments agree."
