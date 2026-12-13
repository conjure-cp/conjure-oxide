set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for model in objective dominance; do
    limit=all
    if [ "$model" = objective ]; then limit=1; fi
    conjure-oxide pretty "$model.essence" > "$tmp/model.essence"
    conjure-oxide solve --solver minion -n "$limit" --output-format json "$tmp/model.essence" > "$tmp/solutions.json"
    jq -e '. == [{"x":1}]' "$tmp/solutions.json" > /dev/null
done
