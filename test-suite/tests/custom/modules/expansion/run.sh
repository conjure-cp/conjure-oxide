set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

conjure-oxide -q pretty calls.essence > "$tmp/printed.essence"
grep -Fq 'letting M be Pairs(n be 3)' "$tmp/printed.essence"
grep -Fq 'letting howMany be solve(M, count)' "$tmp/printed.essence"
grep -Fq 'find r be M' "$tmp/printed.essence"
grep -Fq 'M.inc(n)' "$tmp/printed.essence"
conjure-oxide -q pretty "$tmp/printed.essence" > "$tmp/reprinted.essence"
diff -u "$tmp/printed.essence" "$tmp/reprinted.essence"

for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -v --rewriter "$rewriter" solve --output-format=json "$@" 2>"$tmp/log"
    }
    solve unused.essence --module-query separate | jq -e '. == [{"k":2}]' >/dev/null
    if grep -q 'refining module query' "$tmp/log"; then exit 1; fi

    # The only consumer of howMany is the requested witness.
    solve witness.essence -n all --module-query separate |
        jq -e 'sort_by(.i) == [{"i":1},{"i":2},{"i":3}]' >/dev/null
    if grep -q 'refining module query' "$tmp/log"; then exit 1; fi
    solve witness.essence -n all --show-auxiliaries --module-query separate |
        jq -e 'length == 3 and all(.[]; .howMany == .i and .x == .i)' >/dev/null
    test "$(grep -c 'solved separate module query' "$tmp/log")" = 3

    # Identical counts in the same constraint list have independent strategies.
    # The default outer limit of one must not truncate the inner search.
    solve mixed.essence --module-query 3:15=fold --module-query 3:36=separate |
        jq -e '. == [{"a":3,"b":3}]' >/dev/null
    grep -q '3:15.*Fold' "$tmp/log"
    grep -q '3:36.*Separate' "$tmp/log"
    test "$(grep -c 'solved separate module query' "$tmp/log")" = 1

    solve mixed.essence --module-query mixed.essence:3:36=separate --module-query fold |
        jq -e '. == [{"a":3,"b":3}]' >/dev/null
    grep -q '3:15.*Fold' "$tmp/log"
    grep -q '3:36.*Separate' "$tmp/log"

    solve mixed.essence --heuristic i --responses 2,1 </dev/null |
        jq -e '. == [{"a":3,"b":3}]' >/dev/null
    grep -q '3:15.*Separate' "$tmp/log"
    grep -q '3:36.*Fold' "$tmp/log"

    # Only the five valid instances are demanded. All three filters can
    # reuse their answers, regardless of the order of the conjuncts.
    solve filters.essence --module-query separate |
        jq -e '. == [{"t":30}]' >/dev/null
    test "$(grep -c 'solved separate module query' "$tmp/log")" = 5

    for strategy in fold separate; do
        solve inputs.essence -n all --module-query "$strategy" |
            jq -e 'map([.t,.k]) | sort == [[1,1],[2,2],[3,2]]' >/dev/null
        if test "$strategy" = separate; then
            test "$(grep -c 'tabulating module query' "$tmp/log")" = 1
            test "$(grep -c 'solved separate module query' "$tmp/log")" = 3
        fi
        solve inactive.essence --module-query "$strategy" |
            jq -e '. == [{"r":{"UNSAT":[]}}]' >/dev/null
        solve "$tmp/printed.essence" -n all --module-query "$strategy" |
            jq -e '. == [{"n":3,"r":{"SAT":{"total":4,"x":1,"y":3}}}]' >/dev/null
        solve captured.essence -n all --module-query "$strategy" |
            jq -e 'map([.i,.n]) | sort == [[1,3],[2,2],[3,1]]' >/dev/null
        if test "$strategy" = separate; then
            grep -q 'solved separate module query' "$tmp/log"
        elif grep -q 'solved separate module query' "$tmp/log"; then
            exit 1
        fi
    done
done
# The same source coordinates can occur in two different imported files.
cp inputs.essence "$tmp/left.essence"
cp inputs.essence "$tmp/right.essence"
cat > "$tmp/main.essence" <<'ESSENCE'
import "left.essence" as L
import "right.essence" as R
such that solve(L,sat), solve(R,sat)
ESSENCE
solve "$tmp/main.essence" --module-query fold --module-query left.essence:8:13=separate |
    jq -e '. == [{}]' >/dev/null
grep -q 'left.essence:8:13.*Separate' "$tmp/log"
grep -q 'right.essence:8:13.*Fold' "$tmp/log"
echo 'Queries survive pretty printing and run only when used.'
echo 'Folded, separate and mixed refinements agree.'
