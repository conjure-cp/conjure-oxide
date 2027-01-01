# Slow Essence to Minion translations

This custom test translates 13 instances from the MiniZinc Challenge into
Minion input without running the solver. These models used to spend most of
their time expanding comprehensions and rewriting matrix lookups and sums.

- Nonograms use a transition matrix for each row and column.
- Rotating workforce schedules use a transition matrix and count shifts.
- Room allocation counts patients in each room on each day. The same room
  assignment can contribute to several days.

`run.sh` pairs each Essence model with every parameter file in its directory.
The test compares the number of tables and reified constraints with
`stdout.expected`. This catches changes to how lookups and repeated equality
tests are translated. The test suite records the time for the whole group in
`config.toml`.

Run this test from the repository root with `make test TEST_ARGS=slow_translations`.
