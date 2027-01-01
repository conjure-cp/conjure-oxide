set -eu
solve() {
    conjure-oxide -q solve -n all --output-format=json "$@"
}

# A top-level solution has the same fields as a module solution.
expected='[{"x":1,"y":2,"z":3},{"x":2,"y":1,"z":3}]'
for solver in minion sat z3; do
    records=$(solve --solver "$solver" derived.essence)
    printf '%s\n' "$records" | jq -e --argjson expected "$expected" '
        sort_by(.x) == $expected
    ' >/dev/null
    records=$(solve --solver "$solver" --show-auxiliaries derived.essence)
    printf '%s\n' "$records" | jq -e --argjson expected "$expected" '
        (map(del(.a,.b)) | sort_by(.x)) == $expected and
        all(.[]; .b == .a+1)
    ' >/dev/null
done

# An output letting is a consumer of a query, even without a constraint.
for strategy in fold separate; do
    records=$(solve --module-query "$strategy" main.essence)
    printf '%s\n' "$records" | jq -e --argjson expected "$expected" '
        (map(.r.SAT) | sort_by(.x)) == $expected and
        all(.[]; .cost == .r.SAT.z and .ways == .r.SAT.x)
    ' >/dev/null
done

# Only the requested assignment needs this count. Tabulating all ten
# possible inputs would perform nine unnecessary searches.
log=$(mktemp)
trap 'rm -f "$log"' EXIT
first=$(conjure-oxide -v --module-query separate solve -n 1 --output-format=json \
    output-only.essence 2>"$log")
printf '%s\n' "$first" | jq -e 'length == 1 and .[0].z == .[0].a' >/dev/null
test "$(grep -c 'solved separate module query' "$log")" = 1

# Evaluate derived fields after substituting a solution. Compare values
# printed directly with those returned by both implementations of solve.
direct=$(solve operations.essence)
printf '%s\n' "$direct" | jq -e '
    sort_by(.x) |
    map(.x) == [1,2,3] and
    map(.productPerm) == [[[1,4,2]], [[1,2,4]], [[1,2],[3,4]]] and
    all(.[];
        .small == (.x < 3) and .allowed == .small and
        .negative == (.x == 3) and .wildcard == (.x == 2) and
        (.members | sort) == [.x,4,5] and .split and
        .same == (.x == 1) and .separated == (.x == 1) and
        .selfInverse == (.x == 1) and .backwards)
' >/dev/null
for strategy in fold separate; do
    records=$(solve --module-query "$strategy" project.essence)
    printf '%s\n' "$records" | jq -e --argjson direct "$direct" '
        all(.[]; .fields[0].x == .n) and
        (map(.fields[]) | sort_by(.x)) == ($direct | sort_by(.x))
    ' >/dev/null
done

conjure-oxide -q solve -n all derived.essence | grep '^letting z be '
