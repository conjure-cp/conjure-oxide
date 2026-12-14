# Collections

## Collection Operations

```bnf
<SequenceComparison> ::= <Expression.Sequence> ("substring"
                                              | "subsequence") <Expression.Sequence>
```

## Indexing

Matrices, tuples, records and variants support indexing.

For tuples, indexing starts at 1. For matrices this depends on the index domain; by default this also starts at 1.

```essence
letting a be (4, true, [1, 2], false)
letting b be a[2]
$ b = true
```

# Collection Operations

### `min`

> ```essence
> min(c: collection of int): int
> ```
>
> Returns the minimum integer in collection `c`.

### `max`

> ```essence
> max(c: collection of int): int
> ```
>
> Returns the maximum integer in collection `c`.

### `sum`

> ```essence
> sum(c: collection of int): int
> ```
>
> Returns the sum of all elements in collection `c`.

### `product`

> ```essence
> product(c: collection of int): int
> ```
>
> Returns the product of all elements in collection `c`.

### `and`

> ```essence
> and(c: collection of bool): bool
> ```
>
> Returns `true` if all elements in collection `c` evaluate to `true`.

### `or`

> ```essence
> or(c: collection of bool): bool
> ```
>
> Returns `true` if any element in collection `c` evaluates to `true`.

### `allDifferent`

> ```essence
> allDifferent(c: collection of T): bool
> ```
>
> Returns `true` if all elements of collection `c` are different.

### `allDifferentExcept`

> ```essence
> allDifferentExcept(c: collection of T, e: T): bool
> ```
>
> Returns `true` if all elements of collection `c` are different, ignoring elements of value `e`.
