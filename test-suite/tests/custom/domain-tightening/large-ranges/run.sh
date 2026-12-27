#!/bin/sh
set -eu
trace=$(mktemp)
trap 'rm -f "$trace"' EXIT

# Inspect the whole first model to catch discarded residual constraints.
conjure-oxide --solver z3 solve parity.essence --no-run-solver --rule-trace "$trace" > /dev/null
awk '/^--$/ { exit } NF { print }' "$trace"

# The exact endpoints depend on the work budget. Require a compact domain for each find.
conjure-oxide solve cycle.essence --no-run-solver --rule-trace "$trace" > /dev/null
awk '/^--$/ { exit } /^find [xy]: int\([0-9]+\.\.[0-9]+\)$/ { print $2, "single range" }' "$trace"
