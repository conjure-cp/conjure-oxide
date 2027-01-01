set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve tuple.essence | jq -e '
        [ (false,true) as $a | (false,true) as $b | (false,true) as $c |
          {i:1,t:[[$a,true],[$b,$c]]}, {i:2,t:[[$a,$b],[$c,true]]} ] as $expected |
        sort == ($expected | sort)' >/dev/null
    solve literal.essence | jq -e '. == [{i:1}]' >/dev/null
    solve guard.essence | jq -e 'sort_by(.i) == [
        {i:0,a:1},{i:1,a:2},{i:2,a:4},{i:3,a:1}
    ]' >/dev/null
done
echo "All assignments agree."
