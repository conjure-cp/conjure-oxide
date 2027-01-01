[//]: # (Author: Calum Cooke)

# Sequences

A sequence is an ordered collection. We can have repeated values, and we number the positions from 1.

## Attributes

Use `size` for a fixed length, or `minSize` and `maxSize` for bounds on the length.

```essence
find s : sequence (maxSize 5) of int(1..3)
find t : sequence (injective) of int(1..3)
find u : sequence (size 5, surjective) of int(1..3)
find v : sequence (bijective) of int(1..3)
```

How long can `t` be? At most 3, since we cannot use a value twice.
This gives Minion an upper bound even though we did not give a `maxSize`.
In `u` we have to use each of the three values at least once, and in `v` exactly once.
Over an empty domain the only possible sequence is `sequence()`, provided the length bounds allow it.

## Operators

```essence
letting s be sequence(2,1,2)
```

We can think of `s` as a function from positions to values.
So `s(2)` is 1, `defined(s)` is `{1,2,3}`, `range(s)` is `{1,2}` and `preImage(s,2)` is `{1,3}`.
The application `s(4)` is undefined and `imageSet(s,4)` is the empty set.

When we iterate over a sequence we get both the position and the value.
For example, `[i | (i,x) <- s, x = 2]` gives `[1,3]`.

`sequence(2,2) subsequence s` holds since we can take positions 1 and 3.
`sequence(2,2) substring s` does not hold since these positions are not consecutive.
