# Matrix slices

Suppose the indices of a matrix are -2, 0, 3 and 5.

```essence
letting m be [10,20,30,40; int(-2,0,3,5)]
letting a be m[0..4]
```

What is `a[3]`? We keep the indices of `m` that are between 0 and 4,
including the endpoints. These are 0 and 3, so `a[3]` is 30.
There is no entry at index 1.

| Slice | Value |
| --- | --- |
| `m[0..4]` | `[20,30; int(0,3)]` |
| `m[..0]` | `[10,20; int(-2,0)]` |
| `m[3..]` | `[30,40; int(3,5)]` |
| `m[..]` | `m` |

The bounds need not occur in the index domain. For example, `m[1..2]`
is empty and `sum(m[1..2])` is 0.

We can mix indices and ranges. In `x[i,2..5]` we select row `i` and
keep the columns whose indices lie between 2 and 5. If row `i` does
not exist, the slice is undefined. If the row exists but has no such
columns, the slice is empty.

A range with a bound requires an integer axis. The bounds can depend
on parameters. Oxide does not currently support bounds that depend
on decision variables. A single index such as `i` above can be a
decision variable.
