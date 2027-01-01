set -eu
tmp=$(mktemp -d)
trap 'rm -f "$tmp/model.essence"; rmdir "$tmp"' EXIT

# Iterating a range and counting it must give the same answer, however it is spelt.
check_range() {
    cat > "$tmp/model.essence" <<MODEL
letting f be function(1 --> $1, 2 --> $2)
letting a be range(f)
find n : int(0..2)
such that
    n = |range(f)|,
    n = sum([1 | i <- range(f)]),
    n = sum([1 | i <- a])
MODEL
    for rewriter in baseline optimised; do
        result=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$tmp/model.essence")
        printf '%s\n' "$result" | jq -e --argjson n "$3" '. == [{n: $n}]' > /dev/null
    done
}

for pair in 1,2 2,1; do
    check_range '{1,2}' "{$pair}" 1
    check_range 'mset(1,2)' "mset($pair)" 1
    check_range 'mset(1,1,2)' "mset($pair)" 2
done
check_range 'sequence(1,2)' 'sequence(2,1)' 2
check_range 'function(1 --> 0,2 --> 1)' 'function(2 --> 1,1 --> 0)' 1
check_range 'relation((1,2),(2,1))' 'relation((2,1),(1,2))' 1
check_range 'partition({1,2},{3})' 'partition({3},{2,1})' 1
check_range 'partition({1,2},{3})' 'partition({3,1},{2})' 2
check_range 'permutation((1,2,3))' 'permutation((2,3,1))' 1
check_range 'permutation((1,2,3))' 'permutation((3,2,1))' 2
echo 'All range counts agree.'
