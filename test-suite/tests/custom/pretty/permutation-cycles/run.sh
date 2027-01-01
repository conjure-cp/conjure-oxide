set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
conjure-oxide pretty model.essence > "$tmp/first.essence"
conjure-oxide pretty "$tmp/first.essence" > "$tmp/second.essence"
cmp "$tmp/first.essence" "$tmp/second.essence"
