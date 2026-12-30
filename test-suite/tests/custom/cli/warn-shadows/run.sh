#!/bin/sh
set -eu
unset RUST_LOG
export LC_ALL=C
log=$(mktemp)
trap 'rm -f "$log"' EXIT

warnings() {
    jq -r --arg root "$(pwd -P)/" '
        select(.level == "WARN" and .target == "conjure::parser") |
        .fields.message | split($root) | join("")
    ' "$log"
}

# Warnings are opt-in. They never become part of a solution.
normal=$(conjure-oxide --log-file "$log" --log-format json solve --output-format=json input.essence)
test -z "$(warnings)"
quiet=$(conjure-oxide -q --warn-shadows --log-file "$log" --log-format json solve --output-format=json input.essence 2>&1)
test "$normal" = "$quiet"
printf '%s\n' "$normal" | jq -e '. == [{"answer":23}]' >/dev/null
warnings

# The flag also works after the subcommand. A module may be checked
# for several argument types, and imports have their own names.
diagnostics=$(conjure-oxide pretty --warn-shadows --log-file "$log" --log-format json modules.essence 2>&1 >/dev/null)
printf '%s\n' "$diagnostics" | grep -Fq "'x' shadows the declaration"
warnings | sort

# Repeated domains, separate scopes, pattern tests and wildcards.
conjure-oxide --warn-shadows --log-file "$log" --log-format json pretty clean.essence >/dev/null
test -z "$(warnings)"

# The problem supplies the enum and constructor names, and assigning
# the givens in the parameter file does not hide them.
answer=$(conjure-oxide -q --warn-shadows --log-file "$log" --log-format json solve --output-format=json params.essence input.param)
printf '%s\n' "$answer" | jq -e '. == [{"answer":10}]' >/dev/null
warnings

# Red tests the enum member only where the enum member is still visible.
answer=$(conjure-oxide -q --warn-shadows --log-file "$log" --log-format json solve --output-format=json enum.essence)
printf '%s\n' "$answer" | jq -e '. == [{"answer":18}]' >/dev/null
warnings

# The second parse used to read Conjure's solutions is silent.
conjure-oxide -q --warn-shadows --log-file "$log" --log-format json test-solve compare.essence
warnings
