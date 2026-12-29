set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve sequence.essence sequence.json | jq -e 'sort_by(.i) == ([
        {i:0,x:false,y:false},{i:1,x:false,y:false},
        {i:2,x:true,y:true},{i:3,x:false,y:false}
    ] | map(.a = .x))' >/dev/null
    solve permutation.essence cycle.json | jq -e 'sort_by(.i) == [
        {i:1,x:2,y:3},{i:2,x:3,y:1},{i:3,x:1,y:2},{i:4,x:4,y:4}
    ]' >/dev/null
    solve permutation.essence identity.json | jq -e '
        sort_by(.i) == [range(1;5) as $i | {i:$i,x:$i,y:$i}]' >/dev/null
    solve compose.essence cycle.json | jq -e 'sort_by(.i) == [
        {i:1,j:3},{i:2,j:1},{i:3,j:2},{i:4,j:4}
    ]' >/dev/null
    solve direct.essence cycle.json | jq -e 'sort_by(.i) == [
        {i:1,j:3,k:3},{i:2,j:1,k:1},{i:3,j:2,k:2},{i:4,j:4,k:4}
    ]' >/dev/null
done
echo "All assignments agree."
