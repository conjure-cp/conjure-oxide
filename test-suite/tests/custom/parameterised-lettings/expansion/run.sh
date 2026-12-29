set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for model in calls expanded; do
    conjure-oxide -q pretty "$model.essence" > "$tmp/$model.essence"
    conjure-oxide -q solve --solver minion -n all --output-format json "$model.essence" > "$tmp/$model.json"
done
diff -u "$tmp/expanded.essence" "$tmp/calls.essence"
diff -u "$tmp/expanded.json" "$tmp/calls.json"
conjure-oxide -q solve --solver minion -n all --output-format json "$tmp/calls.essence" > "$tmp/printed.json"
diff -u "$tmp/expanded.json" "$tmp/printed.json"
cat "$tmp/printed.json"
