set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --rewriter "$rewriter" solve --output-format=json -n all "$@"
    }
    for strategy in fold separate; do
        solve pairs.essence --module-query "$strategy" | jq -e '
            map([.a,.n,.r.SAT.x,.r.SAT.y]) | sort ==
            [[5,2,1,4],[5,2,2,3],[6,1,2,4],[7,1,3,4],[8,0,null,null]]
        ' >/dev/null
        # Several pairs share a score and several h values witness a pair.
        # For n=3 tightening empties the local domains before flattening.
        records=$(solve projected.essence --module-query "$strategy")
        printf '%s\n' "$records" | jq -e '
            map([.n,.pairs,.totals]) | sort == [[1,3,2],[2,1,1],[3,0,0]]
        ' >/dev/null
        solve dependent.essence --module-query "$strategy" | jq -e '
            map([.k,.r.SAT.y]) | sort == [[0,null],[1,1],[2,1],[2,2],[3,1],[3,2],[3,3]]
        ' >/dev/null
        solve nested.essence --module-query "$strategy" | jq -e 'map(.r.SAT.x) | sort == [1,2,3]' >/dev/null
        solve fields.essence --module-query "$strategy" | jq -e '. == [{"k":3,"r":{"UNSAT":[]},"s":{"SAT":{}}}]' >/dev/null
    done
    solve witness.essence | jq -e 'sort_by(.x) == [{"x":1},{"x":2},{"x":3}]' >/dev/null
    solve witness.essence --show-auxiliaries | jq -e '
        (map(.x) | sort == [1,2,3]) and all(.[]; .z == .x+.y and .t == .z+.y)
    ' >/dev/null
done
solve dominance.essence --show-auxiliaries | jq -e '. == [{"x":1,"y":1}]' >/dev/null
solve optimal-witness.essence --show-auxiliaries | jq -e '
    (map(.x) | sort == [1,2,3]) and all(.[]; .y == 1 and .z == .x+1)
' >/dev/null
conjure-oxide -q solve -n 2 --output-format=json witness.essence |
    jq -e 'length == 2 and (map(.x) | unique | length == 2)' >/dev/null
echo 'Projected records, choices and all optimal ties agree.'
