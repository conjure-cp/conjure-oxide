set -eu
conjure-oxide -q pretty partial.essence | grep -Fxq 'branching on [y]'
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    for input in input.essence partial.essence; do
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve --minion-varorder static -n 2 --output-format=json "$input" |
            jq -e '. == [{x:false,y:false},{x:true,y:false}]' >/dev/null
        solve "$input" | jq -e '. == [
            {x:false,y:false},{x:false,y:true},{x:true,y:false},{x:true,y:true}
        ]' >/dev/null
    done
    solve empty.essence | jq -e '. == [
        {x:false,y:false},{x:false,y:true},{x:true,y:false},{x:true,y:true}
    ]' >/dev/null
    solve auxiliary.essence | jq -e 'map(.y) == [false,true]' >/dev/null
    solve represented.essence | jq -e '. == [
        {x:false,y:[]},{x:false,y:[1]},{x:true,y:[]},{x:true,y:[1]}
    ]' >/dev/null
    if solve unknown.essence >/dev/null 2>&1; then exit 1; fi
done
echo "All assignments agree."
