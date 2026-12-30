set -eu
tmp=$(mktemp -d)
trap 'rm -f "$tmp/model.essence"; rmdir "$tmp"' EXIT

# Keep each operand inline at depth zero. At larger depths give each a
# chain of names. Include the fallback in the value we name so that the
# first letting still has a value at x = 0.
for depth in 0 1 4; do
    for order in '1,2' '2,1'; do
        echo 'find x : int(0..1)' > "$tmp/model.essence"
        quotient='catchUndefined(1 / x, 2)'
        member=x
        value="({$order},mset($order))"
        i=0
        while [ "$i" -lt "$depth" ]; do
            i=$((i + 1))
            cat >> "$tmp/model.essence" <<MODEL
letting q$i be $quotient
letting a$i be $member
letting v$i be $value
MODEL
            quotient=q$i
            member=a$i
            value=v$i
        done
        cat >> "$tmp/model.essence" <<MODEL
find y : int(0..2)
find z : bool
such that
    y = $quotient,
    ($member != 0) -> ($quotient = 1),
    z = allDifferent([({1,2},mset(1,2)), $value])
MODEL
        for rewriter in baseline optimised; do
            result=$(conjure-oxide -q --solver=minion --rewriter="$rewriter" solve -n all --output-format=json "$tmp/model.essence")
            printf '%s\n' "$result" | jq -e --argjson depth "$depth" '
                sort_by(.x) == ([{x:0,y:2,z:false},{x:1,y:1,z:false}]
                    | map(reduce range(1; $depth+1) as $i (.;
                        .["a\($i)"] = .x | .["q\($i)"] = .y)))
            ' > /dev/null || {
                cat "$tmp/model.essence"
                echo "$rewriter returned $result"
                exit 1
            }
        done
    done
done
echo 'All assignments agree.'
