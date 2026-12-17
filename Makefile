# Make this Makefile auto-documenting
include tools/show-help-minified.make

# Extra flags to be passed to `cargo check` (default: -q).
EXTRA_CARGO_CHECK_FLAGS ?= -q
# Use Cargo.lock to ensure local builds match CI dependency versions.
# Override with `CARGO_LOCKED=` if you explicitly want to update the lockfile.
CARGO_LOCKED ?= --locked
# Extra feature flags to be passed to Cargo (e.g. --features z3-bundled).
CARGO_FEATURES ?=
# Extra arguments passed directly to cargo test and nextest (e.g. TEST_ARGS="alldiff").
TEST_ARGS ?=
# Optional test settings, forwarded to the harness as environment variables.
# MAX_EXPECTED_TIME=N skips tests with recorded times above N seconds (0: no filter).
# TEST_CASE_TIMEOUT=N limits each exhaustive test to N seconds (unset: no timeout).
# NEXTEST_TEST_THREADS=N sets how many tests nextest runs simultaneously.
ifneq ($(origin MAX_EXPECTED_TIME),undefined)
export MAX_EXPECTED_TIME
endif
ifneq ($(origin TEST_CASE_TIMEOUT),undefined)
export TEST_CASE_TIMEOUT
endif
ifneq ($(origin NEXTEST_TEST_THREADS),undefined)
export NEXTEST_TEST_THREADS
endif
CARGO_TARGET_DIR ?= target
CARGO_BIN_DIR ?= $(HOME)/.cargo/bin
CARGO_TEST_WORKSPACE = python3 tools/nextest.py --release $(CARGO_LOCKED) $(CARGO_FEATURES) --workspace --no-fail-fast $(TEST_ARGS)
CARGO_DOC_TEST_WORKSPACE = cargo test --release $(CARGO_LOCKED) $(CARGO_FEATURES) --workspace --doc $(TEST_ARGS)
export PATH := $(CARGO_BIN_DIR):$(PATH)

.PHONY: check
## Runs all hygiene checks. These are the same checks that occur in CI for PRs.
check:
	RUSTFLAGS="-D warnings" cargo check $(EXTRA_CARGO_CHECK_FLAGS) $(CARGO_LOCKED) $(CARGO_FEATURES) --workspace --all-targets
	cargo clippy $(EXTRA_CARGO_CHECK_FLAGS) $(CARGO_LOCKED) $(CARGO_FEATURES) -- -D warnings -A clippy::unwrap_used -A clippy::expect_used
	cargo fmt --check

.PHONY: check-unused-deps
## Check for unused dependencies using `cargo shear`
check-unused-deps: .installed-cargo-extensions.checkpoint
	cargo +nightly shear --expand

.PHONY: build-release
## Builds the release conjure-oxide executable
build-release:
	cargo build $(CARGO_LOCKED) $(CARGO_FEATURES) --bin conjure-oxide --release

.PHONY: build-debug
## Builds the debug conjure-oxide executable
build-debug:
	cargo build $(CARGO_LOCKED) $(CARGO_FEATURES) --bin conjure-oxide

.PHONY: build
## Builds both release and debug conjure-oxide executables
build: build-release build-debug

.PHONY: install
## Installs release conjure-oxide and debug conjure-oxide-debug to ~/.cargo/bin
install: build
	@mkdir -p $(CARGO_BIN_DIR)
	@install -m 755 $(CARGO_TARGET_DIR)/release/conjure-oxide $(CARGO_BIN_DIR)/conjure-oxide
	@install -m 755 $(CARGO_TARGET_DIR)/debug/conjure-oxide $(CARGO_BIN_DIR)/conjure-oxide-debug

.PHONY: test-examples
## Builds and runs the workspace examples
test-examples: SHELL := /bin/bash
test-examples:
	@set -eo pipefail; \
	cargo build --release $(CARGO_LOCKED) $(CARGO_FEATURES) --workspace --examples --message-format=json-render-diagnostics | \
		jq -r 'select(.target.kind == ["example"]) | .executable // empty' | \
		while IFS= read -r example; do \
			echo "Running $$example"; \
			"$$example" </dev/null; \
		done

.PHONY: test
## Runs tests (optional: TEST_ARGS="name_filter")
test: install .installed-cargo-nextest.checkpoint test-examples
	$(CARGO_DOC_TEST_WORKSPACE)
	$(CARGO_TEST_WORKSPACE)

.PHONY: test-coverage
## Runs all tests and produces a coverage report
test-coverage: test-examples
	./tools/coverage.sh

.PHONY: test-accept
## Runs tests in accept mode (also updates expected run times; optional: TEST_ARGS="name_filter")
test-accept: install .installed-cargo-nextest.checkpoint test-examples
	ACCEPT=true $(CARGO_DOC_TEST_WORKSPACE)
	ACCEPT=true $(CARGO_TEST_WORKSPACE)

.PHONY: test-accept-with-max-times
## Runs tests in accept mode, only raising expected run times (optional: TEST_ARGS="name_filter")
test-accept-with-max-times: install .installed-cargo-nextest.checkpoint test-examples
	ACCEPT=with-max-times $(CARGO_DOC_TEST_WORKSPACE)
	ACCEPT=with-max-times $(CARGO_TEST_WORKSPACE)

.PHONY: fix
## Tries to auto-fix hygiene issues reported by `make check`. 
## Fixes will not be applied if there are uncommitted changes: to always apply fixes, use `make fix-dirty`.
fix:
	cargo fmt --all
	cargo fix $(CARGO_LOCKED) $(CARGO_FEATURES)
	cargo clippy -q $(CARGO_LOCKED) $(CARGO_FEATURES) --fix

.PHONY: fix-dirty
## Tries to auto-fix hygiene issues reported by `make check`. 
## Applies fixes even when there are uncommitted changes.
fix-dirty:
	cargo fmt --all
	cargo fix $(CARGO_LOCKED) $(CARGO_FEATURES) --allow-dirty --allow-staged
	cargo clippy -q $(CARGO_LOCKED) $(CARGO_FEATURES) --fix --allow-dirty --allow-staged

# install cargo extensions used in this Makefile (cargo-shear)
.PHONY: install-cargo-extensions
install-cargo-extensions: .installed-cargo-extensions.checkpoint

.installed-cargo-extensions.checkpoint: Makefile
	cargo install cargo-shear
	touch .installed-cargo-extensions.checkpoint

.installed-cargo-nextest.checkpoint: Makefile
	@if ! command -v cargo-nextest >/dev/null 2>&1; then cargo install cargo-nextest --locked; fi
	@touch .installed-cargo-nextest.checkpoint

test-clean:
	cd test-suite/tests/exhaustive/; find -type f -path '**generated**' -delete
	cd test-suite/tests/exhaustive/; find -type f -path '**expected**' -delete
	cd test-suite/tests/exhaustive/; find -type f -path '**stats**' -delete

.PHONY: help
## Shows this help text
help: show-help

.DEFAULT_GOAL : help
