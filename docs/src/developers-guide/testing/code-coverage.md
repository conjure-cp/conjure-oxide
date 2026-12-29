[//]: # (Author: Calum Cooke)
[//]: # (Last Updated: 12/12/2025)

# Code Coverage

## How to Test

Local runs and CI both use [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov)
with Rust nightly. Install the tools once, using a Python virtual environment
for the Python packages.

```sh
rustup toolchain install nightly --component llvm-tools-preview
cargo +nightly install cargo-llvm-cov --locked
python3 -m pip install tree-sitter tree-sitter-rust lxml diff-cover
```

Run `./tools/coverage.sh` and open `target/branch-coverage/html/index.html`.
Use `target/branch-coverage/lcov.info` for editors that support LCOV.
The optional `diff-cover` package adds reports for lines and branches changed
since `origin/main`. Set `BASE_REF` to compare against a different revision.

## Reading the report

Line coverage measures which lines ran. Branch coverage counts how often each
outcome of a condition was taken. The HTML report also shows individual regions
within a line. For example, a call followed by `?` can have a positive line
count even if the error path was never taken.

Use `bug!` for internal errors and `bug_assert!` to check invariants.
We exclude lines devoted to these two macros from line coverage. The HTML
report labels them `exempt`. A line that also runs other code stays in the
report, as do conditions leading to a bug, ordinary error returns and other
assertions. Function, region and branch totals come directly from LLVM.

## Pull requests

Conjure Bot updates one pull request comment as reports for the current commit
arrive. It lists code coverage first, RustDoc coverage second, and the book
preview last, omitting any reports that aren't available. If the bot assigned
the PR to its author, the assignment note appears below the reports.

The tables compare line coverage, branch coverage, and the percentage of
documented items against main. The changed-line report is available alongside
the branch report when `diff-cover` is installed. The PR comment also shows how
many branch outcomes on added or modified lines were taken.

The RustDoc diff percentage counts documented items among the source-defined
public items touched by the PR. Changes to an item's declaration, body, or
attached documentation count, including removal of its documentation. A change to
a member counts that member. Trait implementations inherit the trait's documentation.

## How to Improve
There are numerous way of improving our current code coverage. Below are some some considerations.

### Test-as-you-go
TL;DR - leave the repo in at least as good a condition as you found it.
Make sure whenever you commit something, that you add sufficient tests for it such that the coverage isn't worse than before. This is very easy to forget! 

### Search and Destroy
Use the [coverage script](#how-to-test) to find which files are badly covered, and add tests for them.

## Quirks and Implications
### Cloning (instead of Forking) the Repository
For the most up to date testing advice, look at the [contributing guide](https://github.com/conjure-cp/conjure-oxide/blob/main/CONTRIBUTING.md). As of December 2025, we primarily work by cloning the main repository instead of working in our own forks. To prevent remote code execution, GitHub prevents a GH Action from running code on a fork. This means that our Action for reporting test coverage whenever you push your commits only works if your upstream branch is in the main repository (and not your own fork of it).
