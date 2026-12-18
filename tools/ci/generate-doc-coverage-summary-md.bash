#!/usr/bin/env bash

# Print just the per-crate totals from the RustDoc coverage report.
exec "$(dirname "$0")/generate-doc-coverage-report-md.bash" --summary-only
