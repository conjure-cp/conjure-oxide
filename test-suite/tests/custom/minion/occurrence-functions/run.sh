#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -h c -n all \
        --output-format=json input.essence input.param |
        jq -se '
            def expected: [
                (false,true) as $x |
                (null,0,1) as $a | (null,0,1) as $b |
                (if $x then 1 else 0 end) as $ones |
                {x:$x, counts:({"false":$a,"true":$b} | map_values(select(. != null))),
                 exact:(($a == null or $a == 1-$ones) and ($b == null or $b == $ones)),
                 lower:$x,
                 upper:(($a == null or $a >= 1-$ones) and ($b == null or $b >= $ones))}
            ];
            length == 1 and (.[0] | sort) == (expected | sort)
        ' >/dev/null
done
echo "All 18 assignments agree."
