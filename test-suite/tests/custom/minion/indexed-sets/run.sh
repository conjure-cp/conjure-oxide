set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve matrix.essence | jq -e '
        sort_by(.i,.a) == ([([1],[]) as $other |
          {a:{"1":[1],"2":$other},i:1},
          {a:{"1":$other,"2":[1]},i:2}] | sort_by(.i,.a))' >/dev/null
    solve sparse.essence | jq -e '
        length == 8 and (unique_by(.a,.i) | length) == 8 and
        all(.y == (.a[.i|tostring] == [1]))' >/dev/null
    solve permutation.essence | jq -e '. == [{p:[[[1,2],[1,3]]]}]' >/dev/null
done
echo "All assignments agree."
