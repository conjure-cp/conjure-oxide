# Aggregates and Quantifiers

Aggregates and quantifiers are idiomatic ways of expressing constraints over full collections or domains.

- Aggregates return an **arithmetic result** (sum / min / max of collection).
- Quantifiers return a **boolean result** (for all / there exists).

These expressions are syntactic sugar for [comprehensions](./comprehensions.md).

## Syntax

An aggregate/quantifier can act over a **finite domain**.

The following example sums the powers of two from `2^0` to `2^10`.

```essence
letting a be sum i: int(0..10) . 2 ** i
$ a = 2047
```

We can also iterate over a collection: the following example checks whether the set contains only even numbers:

```essence
letting b be forAll j in {2, 4, 6, 9, 10} . j % 2 = 0
$ b = false
```

## Quantifiers

There are two quantifiers: `forAll` and `exists`.

- `forAll`: true iff the constraint holds for every element.
- `exists`: true iff the constraint holds for at least one element.

```essence
find c : bool such that c = forAll i in {0, 1, 2} . i=i*i
find d : bool such that d = exists i : int(0..4) . i*i=i
$ c = false, d = true
```

## Aggregates

There are three aggregates: `sum`, `min` and `max`.

- `sum`: returns the sum of values yielded by applying the expression to every element.
- `min`: returns the minimum value yielded by applying the expression to every element.
- `max`: returns the maximum value yielded by applying the expression to every element.

```essence
find e : int(0..100) such that e = sum i : int(1..3) . i ** 3
find f : int(-10..10) such that f = min i in {5, 8, -1, 4} . i
find g : int(-10..10) such that g = max i in {5, 8, -1, 4} . i + 1
$ e = 36, f = -1, g = 9
```

## BNF

```bnf
<AggregateExpr> ::= <AggregateType> list(<identifier>
                                       | <tuple>) ("in" <Expression.Collection>
                                                 | ":" <Domain>) "." <Expression.Boolean>

<AggregateType> ::= "forAll" | "exists" | "sum" | "min" | "max"
```
