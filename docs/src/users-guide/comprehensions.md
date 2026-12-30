# Collection comprehensions

Suppose we have `letting xs be [2,1,2]`. We can use the same generator to
build four different collections.

| Comprehension | Value |
| --- | --- |
| `[x \| x <- xs]` | `[2,1,2]` |
| `{x \| x <- xs}` | `{1,2}` |
| `mset(x \| x <- xs)` | `mset(1,2,2)` |
| `sequence(x \| x <- xs)` | `sequence(2,1,2)` |

The set contains one copy of each value. The multiset keeps both copies
of 2. The matrix and the sequence also keep the order.

For a function we generate a pair for each mapping. We can also use
the arrow notation we use in function literals. These two lettings
give us the same function.

```essence
letting f be function((i,i*i) | i : int(1..3))
letting g be function(i --> i*i | i : int(1..3))
```

For a relation we generate a tuple for each row. We can use the whole
tuple if we already have one.

```essence
letting pairs be [(1,2),(2,3),(1,2)]
letting r be relation(p | p <- pairs)
letting converse be relation((y,x) | (x,y) <- pairs)
```

For a partition we generate a set for each part. For a permutation we
generate a tuple for each cycle.

```essence
letting p be partition({i,i+1} | i : int(1,3))
letting q be permutation((i,i+1) | i : int(1,3))
```

We can use a local `letting` in any comprehension. Its name is in scope
in the qualifiers that follow it and in the result. For example, we can
use `square` both in the guard and in the mapping.

```essence
letting squares be function(i --> square |
    i : int(1..5), letting square be i*i, square < 10)
```

This gives us `function(1 --> 1, 2 --> 4, 3 --> 9)`.

Guards work as in matrix comprehensions. When we iterate over a sequence,
we get pairs of positions and values. The positions start at 1 and count
only the entries we kept.

```essence
letting odds be sequence(i | i : int(1..5), i % 2 = 1)
letting indexed be [(j,v) | (j,v) <- odds]
```

Here `indexed` is `[(1,1),(2,3),(3,5)]`.

A [pattern in a generator](matching.md#which-values-do-we-quantify-over)
selects the elements that match it. For example, if `sets` is a
collection of sets of integers, `[y-x | {x,y} <- sets]` gives the
difference between the larger and smaller members of each two-element
set. We skip all the other sets.

## A decision in a generator domain

Suppose we want the first `k` squares and we are choosing `k` ourselves.

```essence
find k : int(0..4)
letting xs be [i*i | i : int(1..k)]
such that |xs| = 3, sum(xs) = 14
```

Either constraint on its own gives us `k = 3`. We get `[1,4,9]` for
`xs`. If we replace both constraints by `xs[3] = 9`, we get 3 and 4.
We need at least three entries for the third one to be 9.

How can we generate the entries without knowing `k`? We know all the
values we might have to try for `i`. We can write the same letting as

```essence
letting xs be [i*i | i : int(1..4), i <= k]
```

We need a finite set of candidates before rewriting starts. We test
each candidate for membership in the original domain. If `k = 0` we
keep none of them. The length and the sum are both 0.

The same rule applies to quantifiers. These two constraints on `k`
are equivalent.

```essence
forAll i : int(1..k) . i*i <= 9
forAll i : int(1..4) . i <= k -> i*i <= 9
```

For `exists` we use conjunction.

```essence
exists i : int(1..k) . i*i = 9
exists i : int(1..4) . i <= k /\ i*i = 9
```

At `k = 0` the universal quantifier is true and the existential one
is false. What if the domain is `int(1..(6/k))`? At `k = 0` the
comparison `i <= 6/k` is false for every candidate. Again the range
is empty.

We still need to know the exact index domain when we declare a matrix
with `find`.

## How wide is a row?

We can ask for the first `k` multiples of 1, 2 and 3.

```essence
find k : int(0..4)
letting rows be [[i*j | i : int(1..k)] | j : int(1..3)]
such that sum(flatten(rows)) = 36
```

This gives us `k = 3`. The rows are `[1,2,3]`, `[2,4,6]` and
`[3,6,9]`. We could equally well write

```essence
letting rows be [[i*j | i : int(1..4), i <= k] | j : int(1..3)]
```

We need to establish that the rows have the same index domain.
We can do this without knowing its length. Here `j` affects the
values we put in the row. We use the same test on `i` in every row.
If `k = 0` we have three empty rows.

What if we use `xs[j]` in place of `k`?

```essence
given xs : matrix indexed by [int(1..3)] of int(1..4)
letting rows be [[i*j | i : int(1..xs[j])] | j : int(1..3)]
```

With `letting xs be [3,3,3]` we get a square matrix. With
`letting xs be [1,2,3]` we reject the instance. We know the parameter
values when we check the index domains.

Change `given` to `find` and we reject the model, even if we add
`such that xs[1] = xs[2], xs[2] = xs[3]`. We use the declared
domains and the expressions that generate the rows for this check.
We can use `xs[1]` in every row if we want a common width. If the
rows really are of different lengths, we can use nested sequences.
