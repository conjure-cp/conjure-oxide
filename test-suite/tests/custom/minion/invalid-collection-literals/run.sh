#!/bin/sh
set -eu
for input in *.essence; do
    for command in pretty solve; do
        if error=$(conjure-oxide -q --solver=minion "$command" "$input" 2>&1); then
            echo "Accepted $input in $command"
            exit 1
        else
            test "$?" = 2
        fi
        echo "$error" | grep -q "$input:"
    done
done
echo 'All inputs rejected with diagnostics.'
