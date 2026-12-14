[//]: # (Author: Conjure Oxide contributors)
[//]: # (Last Updated: 12/12/2026)

# Implementation Guidelines

## Following aliases

```essence
find x : int(1..3)
letting a be x + 1
letting b be a
```

A rule inspecting `b` usually wants to see `x + 1`. Use `Expression::with_resolved`.
It follows aliases at the head of the expression and leaves the operands alone.
Change the second line to `letting a be x` and the same call gives you the
reference to `x`, including its selected representation.

Use `Reference::resolve` if you need to distinguish a decision variable,
a value binding and an unbound declaration. It returns an error on a cycle.
Use `with_one_binding` when a visitor needs to see each declaration along the way.
Quantified bindings can change between visits.

## Matching generators

In `[i | i <- s]`, the declaration of `i` holds the source expression `s`.
Use `Comprehension::matching_generators` to inspect it through aliases.
If you rewrite the generator to a membership guard, keep the original `s`
in `i in s`. A parameter's declared domain can be tighter than the domain
inferred from its value.

Use `Comprehension::represented_generator` for a representation-specific rule.

- `ReprLookup::Selected` requires the requested representation to be selected on this use.
- `ReprLookup::SelectedOrStored` also allows the rule to use a representation stored on the declaration when this use has no selection.

Neither option overrides a different selection.

## Comparing Essence values

`allDifferent([{1,2},{2,1}])` is false. The two literals have different ASTs and
denote the same set. Rust equality on `Literal` compares syntax.

Use `a.essence_eq(b)` and `a.essence_cmp(b)` for evaluated values.
Use `EssenceValueSet` and `EssenceValueMap` for membership and lookup.
Both accept owned and borrowed keys via `EssenceValue::from`.
A `HashSet<Literal>` would count the two sets above separately.

Test the inline expression and an alias chain. Reorder an unordered operand,
then change something that matters. For example, `mset(1,2,1)` and
`mset(1,1,2)` are equal. Removing one of the `1`s changes the value.
