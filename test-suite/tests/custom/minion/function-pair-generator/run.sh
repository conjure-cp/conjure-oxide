#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.f) == ([
                [null,false,true][] as $a | [null,false,true][] as $b |
                {f:({"0":$a,"1":$b} | with_entries(select(.value != null))),
                 n:(if $b == null then 0 elif $b then 2 else 1 end),b:($a==false)}
            ] | map(.g = .f) | sort_by(.f)))' >/dev/null
    done
done
echo "All assignments agree."
