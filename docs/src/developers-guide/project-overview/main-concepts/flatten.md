<!-- maturity: draft
authors: Edward Lowe
created: 21-12-25
---- -->

# Flatten

Suppose we have the following matrix.

```essence
letting m be [10,20,30,40; int(-2,0,3,5)]
letting a be m[0..4]
```

The slice keeps indices 0 and 3. `flatten(a)` gives us `[20,30]`, so
`a[3]` and `flatten(a)[2]` both give us 30. This is useful even when we
start with a one-dimensional matrix.

## How many dimensions do we flatten?

`flatten(m)` puts all the entries into a single list in row-major order.
The last index varies fastest.

`flatten(0,m)` gives us `m` with its original indices. For positive `n`,
`flatten(n,m)` combines the first `n+1` dimensions into one. We number
the resulting entries from 1 and keep the indices of the remaining dimensions.

```essence
letting t be [[[1,2; int(4..5)], [3,4; int(4..5)]]]
letting rows be flatten(1,t)
```

Here `rows[2,4]` is 3. We can sum a row with `sum(rows[2,..])`.
To sum all four entries, we can use `sum(flatten(t))` or
`sum(flatten(2,t))`. A depth of 3 would require a fourth dimension.

## In Oxide

The optional expression in `Flatten(Metadata, Option<Moo<Expression>>, Moo<Expression>)`
holds the depth. The parser accepts an integer literal here.
`Expression::domain_of` computes the size of the new index domain from
the dimensions we combine.

`flatten_matrix_literal` collects the entries of a literal and
`flatten_matrix_components` reads the entries of a represented matrix.
Both pass the entries to `rebuild_flattened` in
`crates/conjure-cp-rules/src/types/matrix/flatten.rs`.
For a partial flatten we use the result domain to rebuild the rows.
This also tells us how many empty rows to keep when there are no entries.
