#!/bin/sh
set -eu
# Check both the row sizes and their fixed-length representations.
# A variable-length row would have an additional length variable.
model=$(conjure-oxide solve input.essence input.param --no-run-solver)
printf '%s\n' "$model" | awk '/^find locs#components_[0-9]+(#explicit_[0-9]+)?:/ {print}'
