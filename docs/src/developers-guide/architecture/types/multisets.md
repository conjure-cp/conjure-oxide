# Multisets
## What Are Multisets
A multiset is a datatype for storing a set of objects where objects can occur more than once, but the ordering of objects does not matter.
Multisets have attributes and a single domain. A multiset can be defined for both `GroundDomain` and `UnresolvedDomain`.

## Attributes
* A **cardinality** attribute, as a range; `size`, `minSize`, `maxSize`.
* An **occurrence** attribute, as a range; `minOccur`, `maxOccur`.

In the original conjure implementation, a multiset was _infinite_ without `size`, `maxSize`, or `maxOccur`. 
In the new conjure-oxide implementation, a variable's domain is _ground_ if it is fully-bounded (i.e. has a `minSize` and `maxSize`).

```essence
$ Valid
find foo: multiset (maxSize 5, minOccur 2) of int(1..10)
find bar: multiset (size 3) of int(1..4)


$ Invalid
find fizz: multiset of int(1..10)               $ there must be a upper-bounded size attribute
find buzz: multiset (minSize 3) of int(1..10)   $ this is a lower bound, there is no upper bound on the size attribute
```

## Frequency

`freq(m,x)` is the number of occurrences of `x` in the multiset `m`.
For example, if `m = mset(1,1,3)`, then `freq(m,1) = 2` and `freq(m,2) = 0`.

Both arguments can contain decision variables.

```essence
find m : mset (size 3) of int(1..3)
find x : int(1..3)
such that freq(m,x) = 2
```

This requires one of the three values to occur twice. The third element must
be different from `x`. Writing `x in m` would allow one, two or three
occurrences.

The constant evaluator compares the elements using Essence equality.
For a decision multiset, the occurrence, counts, repetition and packed
representations each use the same count as their membership test.
