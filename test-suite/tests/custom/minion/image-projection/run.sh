set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    tmp=$(mktemp -d)
    trap 'rm -f "$tmp/pretty.essence"; rmdir "$tmp"' EXIT
    for file in sequence.essence function.essence record.essence; do
        case "$file" in
            sequence.essence) expected='[{s:[{a:true}]}]' ;;
            function.essence) expected='[{f:{"1":[true]}}]' ;;
            record.essence) expected='[{f:{"1":{a:true}}}]' ;;
        esac
        solve "$file" | jq -e ". == $expected" >/dev/null
        conjure-oxide -q pretty "$file" >"$tmp/pretty.essence"
        solve "$tmp/pretty.essence" | jq -e ". == $expected" >/dev/null
    done
    rm -f "$tmp/pretty.essence"
    rmdir "$tmp"
    trap - EXIT
done
echo "All assignments agree."
