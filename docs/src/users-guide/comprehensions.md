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
