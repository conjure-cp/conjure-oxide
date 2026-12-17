set -eu
for rewriter in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$@"
    }
    solve function.essence | jq -e '
        sort_by(.f) == ([(null,0,1) as $a | (null,0,1) as $b |
            ({"0":$a,"1":$b} | with_entries(select(.value!=null))) as $f |
            (if $a==null then 0 else 1 end) as $i |
            {f:$f,i:$i,p:([$a,$b]|map(select(.==1))|length),
             s:($f|length),m:($f|length),r:($f|length),d:$i,
             inv:(all($f|to_entries[]; $f[.value|tostring]==(.key|tonumber))),
             swap:($a==1 and $b==0)}] | sort_by(.f))' >/dev/null
    solve relation.essence | jq -e '
        length == 16 and (unique_by(.x|sort)|length) == 16 and
        all(.s == (.x|length) and .m == .s)' >/dev/null
done
echo "All assignments agree."
