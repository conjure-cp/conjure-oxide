#!/bin/bash

set -e

# coverage.sh
echo_err () {
  echo "$@" 1>&2
}

usage () { 
  echo_err 'coverage.sh [--branch]'
  echo_err ''
  echo_err 'Generate code coverage reports for the repository.'
  echo_err 'This generates target/debug/lcov.info (for editors) and target/debug/coverage/index.html.'
  echo_err 'If diff-cover is available, adds diff-coverage.html to the HTML report directory.'
  echo_err 'With --branch, uses cargo-llvm-cov and writes HTML and LCOV to target/branch-coverage.'
}

BRANCH_COVERAGE=0
case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  --branch) BRANCH_COVERAGE=1; shift ;;
esac
if [ "$#" -ne 0 ]; then
  usage
  exit 2
fi

# Coverage uses nightly, including Cargo commands launched by the test tools.
export RUSTUP_TOOLCHAIN=nightly

if ! command -v rustup &> /dev/null 
then
  echo_err "rustup is not found!"
  exit 1
fi

if ! command -v cargo &> /dev/null 
then
  echo_err "cargo is not found!"
  exit 1
fi

if ! command -v cargo-nextest &> /dev/null; then
  echo_err "info: installing cargo-nextest"
  cargo install cargo-nextest --locked
fi

if ! command -v jq &> /dev/null 
then
  echo_err "jq is not found!"
  exit 1
fi

# Allow the script to be invoked from any working directory.
cd "$(dirname "${BASH_SOURCE[0]}")/.."
PROJECT_ROOT=$(pwd -P)
if [ "$BRANCH_COVERAGE" = 1 ]; then
  BRANCH_REPORT_DIR="$PROJECT_ROOT/target/branch-coverage"
  TARGET_DIR="$BRANCH_REPORT_DIR/build"
  export CARGO_TARGET_DIR="$TARGET_DIR"
else
  TARGET_DIR=$(set -o pipefail; cargo metadata --no-deps --format-version 1 | jq -er .target_directory)
fi

export CARGO_INCREMENTAL=0
if [ "$BRANCH_COVERAGE" = 1 ]; then
  if ! command -v cargo-llvm-cov &> /dev/null; then
    echo_err 'Install cargo-llvm-cov with cargo install cargo-llvm-cov --locked.'
    exit 1
  fi
  # Read branch counts directly from LLVM. grcov treats LLVM's zero counts as hits.
  COVERAGE_ENV=$(cargo +nightly llvm-cov show-env --export-prefix --branch --doctests)
  eval "$COVERAGE_ENV"
  cargo +nightly llvm-cov clean --workspace
else
  if ! rustup component list --installed | grep -Eq 'llvm-tools-preview|llvm-tools'; then
    rustup component add llvm-tools-preview
  fi
  if ! command -v grcov &> /dev/null; then
    echo_err "info: installing grcov"
    cargo install grcov --locked
  fi
  export RUSTFLAGS="$RUSTFLAGS -Cinstrument-coverage"
  export RUSTDOCFLAGS="$RUSTDOCFLAGS -C instrument-coverage -Zunstable-options --persist-doctests target/debug/doctestbins"

  # Cached raw profiles can be incompatible and cause extra output on stderr.
  rm -rf "${TARGET_DIR}/coverage"
  export LLVM_PROFILE_FILE="${TARGET_DIR}/coverage/conjure-oxide-%p-%m.profraw"
  mkdir -p "${TARGET_DIR}/coverage"
fi
CARGO_FEATURE_ARGS=()
if [[ -n "${CARGO_FEATURES:-}" ]]; then
  read -r -a CARGO_FEATURE_ARGS <<< "$CARGO_FEATURES"
fi
# Custom tests resolve conjure-oxide binaries from PATH; during coverage we want
# them to use the freshly built instrumented debug binary for both names.
export PATH="${TARGET_DIR}/debug:${PATH}"

# regex patterns to ignore
GRCOV_EXCLUDE_LINES=(
  'consider covered'
  'bug!'
  'bug_assert!'
  '#\[derive'
  '#\[register_rule'
  'register_rule_set!'
  '^[[:space:]]*//'
)

# construct an or regex
GRCOV_EXCLUDE_FLAG="--excl-line=$(echo ${GRCOV_EXCLUDE_LINES[@]} | tr ' ' '|')"

GRCOV_IGNORE_FLAGS=(
  '--ignore-not-existing'
  '--ignore'
  "${HOME}"'/.cargo/**/*.rs'
  '--ignore'
  'target/**/*.rs'
  '--ignore'
  '**/examples/*.rs'
  '--ignore'
  '**/build.rs'
  '--ignore'
  'test-suite/tests/generated_tests.rs'
)

echo_err "info: building"
cargo +nightly build --workspace "${CARGO_FEATURE_ARGS[@]}"

# Some custom tests explicitly invoke conjure-oxide-debug. During coverage we
# only build the instrumented debug binary, so expose it under both names.
ln -sf conjure-oxide "${TARGET_DIR}/debug/conjure-oxide-debug"

echo_err "info: running tests"
cargo +nightly test --workspace --doc "${CARGO_FEATURE_ARGS[@]}"
python3 tools/nextest.py +nightly --workspace "${CARGO_FEATURE_ARGS[@]}"

echo_err "info: generating coverage reports"
if [ "$BRANCH_COVERAGE" = 1 ]; then
  REPORT_HTML_DIR="$BRANCH_REPORT_DIR/html"
  REPORT_LCOV="$BRANCH_REPORT_DIR/lcov.info"
  cargo +nightly llvm-cov report --branch --doctests --html --output-dir "$BRANCH_REPORT_DIR"
  cargo +nightly llvm-cov report --branch --doctests --lcov --output-path "$REPORT_LCOV"
  cargo +nightly llvm-cov clean --profraw-only
else
  REPORT_HTML_DIR=./target/debug/coverage
  REPORT_LCOV=./target/debug/lcov.info
  grcov "${TARGET_DIR}/coverage" -s . --binary-path ./target/debug -t html\
    "${GRCOV_IGNORE_FLAGS[@]}" ${GRCOV_EXCLUDE_FLAG}\
    -o "$REPORT_HTML_DIR" || { echo_err "fatal: html coverage generation failed" ; exit 1; }

  echo_err "info: html coverage report generated to target/debug/coverage/index.html"

  # Some grcov versions/layouts emit HTML under target/debug/coverage/html/.
  # Normalise to a single root to avoid stale or duplicated report trees.
  if [ -d ./target/debug/coverage/html ]; then
    echo_err "info: normalising grcov html output layout"
    rsync -a --delete ./target/debug/coverage/html/ ./target/debug/coverage/
    rm -rf ./target/debug/coverage/html
  fi

  grcov "${TARGET_DIR}/coverage" -s . --binary-path ./target/debug -t lcov\
    "${GRCOV_IGNORE_FLAGS[@]}" ${GRCOV_EXCLUDE_FLAG}\
    -o "$REPORT_LCOV" || { echo_err "fatal: lcov coverage generation failed" ; exit 1; }

  echo_err "info: lcov coverage report generated to target/debug/lcov.info"
  rm -rf "${TARGET_DIR}/coverage"/*.profraw
fi

# diff-cover's LCOV parser is strict about FN/FNDA. Rust can emit commas in
# function names, which makes those lines look malformed to diff-cover.
# We keep the full LCOV for editors and filter FN/FNDA only for diff coverage.
DIFF_COVER_LCOV="$(dirname "$REPORT_LCOV")/diff-cover.lcov"
awk -v prefix="SF:$PROJECT_ROOT/" '
  /^(FN|FNDA):/ { next }
  index($0, prefix) == 1 { $0 = "SF:" substr($0, length(prefix) + 1) }
  { print }
' "$REPORT_LCOV" > "$DIFF_COVER_LCOV"

# Optional: diff-only coverage report for PR changes
if command -v python3 &> /dev/null; then
  if python3 -c "import diff_cover" &> /dev/null; then
    BASE_REF="${BASE_REF:-origin/main}"
    if git rev-parse --verify --quiet "$BASE_REF" > /dev/null; then
      echo_err "info: generating diff-only coverage report against ${BASE_REF}"
      DIFF_COVER_FAIL_UNDER="${DIFF_COVER_FAIL_UNDER:-0}"
      python3 -m diff_cover.diff_cover_tool \
        --compare-branch "$BASE_REF" \
        --fail-under "$DIFF_COVER_FAIL_UNDER" \
        --format "html:$REPORT_HTML_DIR/diff-coverage.html,json:$REPORT_HTML_DIR/diff-coverage.json" \
        "$DIFF_COVER_LCOV"
      if [ "$BRANCH_COVERAGE" = 1 ]; then
        python3 tools/diff-branch-coverage.py "$BASE_REF" "$DIFF_COVER_LCOV" \
          > "$REPORT_HTML_DIR/diff-branch-coverage.json"
      fi
      echo_err "info: diff-only coverage report generated to $REPORT_HTML_DIR/diff-coverage.html"
    else
      echo_err "info: base ref '${BASE_REF}' not found; skipping diff-only coverage"
      echo_err "info: ensure the base ref is fetched (e.g., git fetch origin main)"
    fi
  else
    echo_err "info: diff-cover not installed; skipping diff-only coverage"
    echo_err "info: install with: python3 -m pip install diff-cover"
  fi
else
  echo_err "info: python3 not found; skipping diff-only coverage"
fi

echo "info: coverage HTML report path: $(realpath "$REPORT_HTML_DIR/index.html")"
