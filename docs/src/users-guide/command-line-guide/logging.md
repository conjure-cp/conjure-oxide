# Logging

**This document is a work in progress - for a full list of logging options,
see Conjure Oxide's `--help` output.**

## To `stderr`

The verbosity flags form a detail ladder:

+ With no flag, only warnings are logged.
+ `-q` / `--quiet` disables logs on `stderr`.
+ `-v` logs concise stage information such as parsing, rewriting, and running the solver.
+ `-vv` additionally logs successful rule applications.
+ `-vvv` additionally logs every rule attempt, including failures. This can be expensive and
  produce a very large amount of output.

The **`RUST_LOG`** environment variable remains available as an advanced override for selecting
levels or modules when no verbosity flag is supplied. Explicit `-v`/`-vv`/`-vvv` and `--quiet`
take precedence over it.

## Warnings about shadowed names

Suppose we have the following model in `names.essence`.

```essence
letting x be 10
letting xs be [x + 1 | x : int(1..3)]
```

Which `x` did we add 1 to? The generator introduces a new `x`, so we
get `[2,3,4]`. The `x` on the first line still has the value 10. We say
that the generator's `x` *shadows* the earlier one.

This is allowed, but it can be easy to do by accident. We can ask
Conjure Oxide to point out both declarations.

```sh
conjure-oxide --warn-shadows pretty names.essence
```

```text
names.essence:2:24: 'x' shadows the declaration at names.essence:1:9
```

The numbers are the line and column of each name. If we reuse a name
several times, each warning points to the declaration it hides. The
same check applies to parameters, [pattern bindings](../matching.md),
record fields, variant alternatives and names in modules. If a name
in a parameter file shadows a constructor declared in the problem,
the warning gives the location in each file.

We can see a shadowing declaration in a module even if we never
call it. For example, a `find` in the module may hide a parameter.
Whether a name in a pattern is a binding can depend on the type of
an argument. We check these patterns when we check the module body
for that argument type.

We can use `--warn-shadows` with `solve` and `test-solve` too. The
warnings go to `stderr` and any log file we request. They are off by
default and have no effect on the solutions.

## To a file

`--log-file <PATH>` creates one general log file. Its format and detail are independent of the
terminal verbosity:

```sh
conjure-oxide solve model.essence \
  --log-file attempts.json \
  --log-format json \
  --log-detail attempts
```

`--log-format` accepts `text` (the default) or `json`. `--log-detail` accepts `stages` (the
default), `applications`, or `attempts`. The supplied filename is used exactly as written and is
truncated at the start of the run.

### Example: Logging Rule Applications

Different log levels provide different information about the rules applied to
the model:

+ `-vv` prints rules that were successfully applied to the model.

+ `-vvv` additionally prints every attempted rule and whether it succeeded.

To see TRACE logs in a pretty format (mainly useful for
debugging):

```sh
conjure-oxide solve -vvv <model>
```

Or, using cargo:

```sh
cargo run -- solve -vvv <model>
```

### Example: Tracing SAT Solver Rules

When working with the SAT solver, you can trace the complete transformation pipeline:

```bash
cargo run -- solve --solver sat -vvv my_problem.essence
```

This will show:

+ Integer-to-boolean conversions
+ Operation transformations
+ Tseytin transformations
+ All rules that were tried and applied

> Which integer encoding each variable gets -- `direct`, `order`, `twos_complement`, `sign_magnitude`, `offset` or `rank` -- is a
> representation choice made per declaration rather than part of the solver name. Use
> `--heuristic` to steer it: `-h i` prompts for each choice, and `-h c` (the default) takes the
> most compact.

For more detailed testing output (including JSON traces and rewritten models), run specific tests:

```bash
cargo nextest run -E 'test(<test_name>)'
```

This generates `.json` and `.txt` files containing rule traces, parsed Essence, solutions, and the rewritten model.

## Execution statistics

Use `--stats <PATH>` to save execution timings, configuration, modelling choices, and rewrite-rule
counts. The filename extension selects TOML or JSON; both formats contain the same statistics:

```sh
conjure-oxide solve model.essence --stats stats.toml
conjure-oxide solve model.essence --stats stats.json
```

The path must end in `.toml` or `.json`. An existing statistics file retains other configurations
and replaces the rows for the current configuration. `--no-run-solver` records translation
statistics without solver timings.
