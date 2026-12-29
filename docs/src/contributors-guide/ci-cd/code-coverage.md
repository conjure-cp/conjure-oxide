## Code coverage

Follow the [local coverage instructions](../../developers-guide/testing/code-coverage.md#how-to-test)
to install the tools and run `./tools/coverage.sh`.

CI runs the same script. It uses `cargo-llvm-cov` to instrument the workspace
and collect profiles from doctests, nextest and the CLI binaries invoked by
custom tests. The script then applies the `bug!` and `bug_assert!` line
exemptions to the HTML and LCOV reports before computing diff coverage.

CI publishes the HTML report and the four line and branch totals in
`coverage-totals.txt` for the shared PR comment.

### Doc Coverage
**Text:** This prints a doc coverage table for all crates in the repo:
```sh
RUSTDOCFLAGS='-Z unstable-options --coverage' cargo +nightly doc --workspace --no-deps
```


**JSON:**
Although we don't use it yet, we can get doc coverage information as JSON. This will be useful for prettier and more useful output:

```sh
RUSTDOCFLAGS='-Z unstable-options --coverage --output-format json' cargo +nightly doc --workspace --no-deps
```

**Reading**

See the unstable options section of the rustdoc book. [Link](https://doc.rust-lang.org/rustdoc/unstable-features.html).

---

*This section had been taken from the 'Coverage' page of the conjure-oxide wiki*
