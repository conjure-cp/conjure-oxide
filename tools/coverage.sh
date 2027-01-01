#!/bin/bash

set -eo pipefail

usage() {
  echo 'usage: tools/coverage.sh'
  echo 'Generate line and branch coverage in target/branch-coverage/{html/index.html,lcov.info}.'
}

case "${1:-}" in
  -h|--help) usage; exit 0 ;;
esac
if [ "$#" -ne 0 ]; then
  usage >&2
  exit 2
fi

# Use nightly throughout, including Cargo commands launched by the test tools.
export RUSTUP_TOOLCHAIN=nightly
cd "$(dirname "${BASH_SOURCE[0]}")/.."
PROJECT_ROOT=$(pwd -P)
REPORT_DIR="$PROJECT_ROOT/target/branch-coverage"
REPORT_HTML_DIR="$REPORT_DIR/html"
REPORT_LCOV="$REPORT_DIR/lcov.info"
export CARGO_TARGET_DIR="$REPORT_DIR/build"
export CARGO_INCREMENTAL=0

if ! command -v cargo-llvm-cov >/dev/null; then
  echo 'Install cargo-llvm-cov with cargo +nightly install cargo-llvm-cov --locked.' >&2
  exit 1
fi
if ! python3 -c 'from tree_sitter import QueryCursor; import tree_sitter_rust, lxml.html'; then
  echo 'Install the coverage dependencies with python3 -m pip install tree-sitter tree-sitter-rust lxml.' >&2
  exit 1
fi
if ! command -v cargo-nextest >/dev/null; then
  cargo install cargo-nextest --locked
fi

COVERAGE_ENV=$(cargo llvm-cov show-env --sh --branch --doctests)
eval "$COVERAGE_ENV"
cargo llvm-cov clean --workspace

CARGO_FEATURE_ARGS=()
if [[ -n "${CARGO_FEATURES:-}" ]]; then
  read -r -a CARGO_FEATURE_ARGS <<< "$CARGO_FEATURES"
fi
# Custom tests resolve conjure-oxide binaries from PATH; during coverage we want
# them to use the freshly built instrumented debug binary for both names.
export PATH="${CARGO_TARGET_DIR}/debug:${PATH}"

echo >&2 "info: building"
cargo build --workspace "${CARGO_FEATURE_ARGS[@]}"

# Some custom tests explicitly invoke conjure-oxide-debug. During coverage we
# only build the instrumented debug binary, so expose it under both names.
ln -sf conjure-oxide "${CARGO_TARGET_DIR}/debug/conjure-oxide-debug"

echo >&2 "info: running tests"
cargo test --workspace --doc "${CARGO_FEATURE_ARGS[@]}"
python3 tools/nextest.py --workspace "${CARGO_FEATURE_ARGS[@]}"

echo >&2 "info: generating coverage reports"
cargo llvm-cov report --branch --doctests --html --output-dir "$REPORT_DIR"
cargo llvm-cov report --branch --doctests --lcov --output-path "$REPORT_LCOV"
cargo llvm-cov clean --profraw-only
python3 tools/ci/bug-coverage.py "$REPORT_LCOV" "$REPORT_HTML_DIR"

# diff-cover's LCOV parser is strict about FN/FNDA. Rust can emit commas in
# function names, which makes those lines look malformed to diff-cover.
# We keep the full LCOV for editors and filter FN/FNDA only for diff coverage.
DIFF_COVER_LCOV="$REPORT_DIR/diff-cover.lcov"
awk -v prefix="SF:$PROJECT_ROOT/" '
  /^(FN|FNDA):/ { next }
  index($0, prefix) == 1 { $0 = "SF:" substr($0, length(prefix) + 1) }
  { print }
' "$REPORT_LCOV" > "$DIFF_COVER_LCOV"

# Optional: diff-only coverage report for PR changes
BASE_REF="${BASE_REF:-origin/main}"
if ! python3 -c 'import diff_cover' 2>/dev/null; then
  echo 'info: install diff-cover for coverage of changed lines and branches' >&2
elif ! git rev-parse --verify --quiet "$BASE_REF" >/dev/null; then
  echo "info: base ref '$BASE_REF' not found, skipping diff coverage" >&2
else
  python3 -m diff_cover.diff_cover_tool \
    --compare-branch "$BASE_REF" \
    --fail-under "${DIFF_COVER_FAIL_UNDER:-0}" \
    --format "html:$REPORT_HTML_DIR/diff-coverage.html,json:$REPORT_HTML_DIR/diff-coverage.json" \
    "$DIFF_COVER_LCOV"
  python3 tools/diff-branch-coverage.py "$BASE_REF" "$DIFF_COVER_LCOV" \
    > "$REPORT_HTML_DIR/diff-branch-coverage.json"
fi

echo "info: coverage HTML report path: $REPORT_HTML_DIR/index.html"
