set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve input.essence input.json | jq -e 'sort_by(.x) == [
        {x:false,y:false,z:true},{x:true,y:true,z:false}
    ]' >/dev/null
    solve partial.essence partial.json | jq -e 'sort_by(.x) == [
        {x:0,z:false},{x:1,z:false},{x:2,z:true},{x:3,z:false}
    ]' >/dev/null
    solve projection.essence projection.json | jq -e 'sort_by(.x) == [
        {x:1,a:false,b:true,c:true},{x:2,a:true,b:false,c:false}
    ]' >/dev/null
    solve keys.essence keys.json | jq -e 'sort_by(.z) == [
        {s:[],r:{flag:false},z:false},{s:[1],r:{flag:true},z:true}
    ]' >/dev/null
done
echo "All assignments agree."
