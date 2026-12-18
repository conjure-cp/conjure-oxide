#!/bin/sh
set -eu
conjure-oxide -q solve --solver minion -n all --output-format json input.essence |
    jq -se 'length == 1 and .[0] == [{x:1}]' >/dev/null
echo "Applied the declared function."
