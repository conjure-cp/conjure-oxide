set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
conjure-oxide -q pretty calls.essence > "$tmp/printed.essence"
grep -Fq 'letting Prefix(' "$tmp/printed.essence"
grep -Fq 'Prefix(3)' "$tmp/printed.essence"
grep -Fq 'next(i be x, n be 3)' "$tmp/printed.essence"
conjure-oxide -q pretty "$tmp/printed.essence" > "$tmp/reprinted.essence"
diff -u "$tmp/printed.essence" "$tmp/reprinted.essence"

for model in calls.essence expanded.essence "$tmp/printed.essence"; do
    name=$(basename "$model" .essence)
    conjure-oxide -q solve --solver minion -n all --output-format json "$model" > "$tmp/$name.json"
done
diff -u "$tmp/expanded.json" "$tmp/calls.json"
diff -u "$tmp/expanded.json" "$tmp/printed.json"
cat "$tmp/printed.json"
