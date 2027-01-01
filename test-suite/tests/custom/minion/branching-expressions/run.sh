set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    first() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve --minion-varorder static -n 2 --output-format=json "$1"
    }
    conjure-oxide -q pretty indexed.essence | grep -Fxq 'branching on [x[2]]'
    first indexed.essence | jq -e 'sort == [{x:[false,false]},{x:[true,false]}]' >/dev/null
    first computed.essence | jq -e 'sort == [{x:0,y:0},{x:1,y:0}]' >/dev/null
    first undefined.essence | jq -e 'sort == [{x:0,y:0},{x:1,y:0}]' >/dev/null
    solve undefined.essence | jq -e 'sort == [
        {x:0,y:0},{x:0,y:1},{x:1,y:0},{x:1,y:1}
    ]' >/dev/null
    solve partial.essence | jq -e 'sort == ([
        (0,1,2) as $i | (false,true) as $a | (false,true) as $b | {i:$i,x:[$a,$b]}
    ] | sort)' >/dev/null
    solve variant.essence | jq -e 'sort == ([{v:{A:false}},{v:{A:true}},{v:{B:0}},{v:{B:1}}] | sort)' >/dev/null
    if error=$(solve auxiliary.essence 2>&1); then exit 1; fi
    echo "$error" | grep -q 'findAux'
done
echo "All assignments agree."
