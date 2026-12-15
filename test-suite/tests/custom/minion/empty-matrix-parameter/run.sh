#!/bin/sh
set -eu
for parameter in empty.param empty.json keys.json; do
    for rw in baseline optimised; do
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence "$parameter" |
            jq -se 'length == 1 and .[0] == [{"n":[]}]' >/dev/null
    done
done
echo 'All assignments agree.'
