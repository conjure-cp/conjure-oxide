set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    tmp=$(mktemp -d)
    trap 'rm -f "$tmp/value.param"; rmdir "$tmp"' EXIT
    conjure-oxide -q --solver=minion --rewriter="$rewriter" solve --output-format=essence \
        ../enum-json/restricted-output.essence >"$tmp/value.param"
    solve input.essence "$tmp/value.param" | jq -e '. == [{a:1}]' >/dev/null
    rm -f "$tmp/value.param"
    rmdir "$tmp"
    trap - EXIT
done
echo "All assignments agree."
