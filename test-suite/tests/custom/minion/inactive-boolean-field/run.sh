#!/bin/sh
set -eu
for model in *.essence; do
    for rw in baseline optimised; do
        for expander in native via-solver via-solver-ac; do
            conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$model" |
                jq -se 'length == 1 and (.[0] | sort_by(.v) == [
                    {v:{b:false},x:false,y:true,z:true},
                    {v:{b:true},x:true,y:false,z:true},
                    {v:{n:0},x:false,y:true,z:true}
                ])' >/dev/null
        done
    done
done
echo "All assignments agree."
