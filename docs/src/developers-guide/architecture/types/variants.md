[//]: # (Author: Nicholas Davidson)
[//]: # (Last Updated: 31/12/2026)

# Variants

A variant has one active alternative. For example, the following domain
has two alternatives, one of which carries an integer.

```essence
letting Maybe be domain variant { Some : int(1..42), None }
letting answer be Some(42)
letting missing be None
```

## Parsing values and patterns

`Some(42)` and `variant { Some = 42 }` construct the same value. Likewise
`None` and `variant { None }` both carry the empty tuple. In a pattern
`Some(n)` and `variant { Some = n }` both bind `n` to the payload.
See [the matching guide](../../../users-guide/matching.md#two-ways-to-write-a-variant)
for examples in generators and quantified expressions.

The parser resolves each name against the declarations in scope.
Both spellings of a value produce `AbstractLiteral::Variant(Moo<Field<T>>)`.
A constructor has a singleton variant type. `ReturnType::merge_literal_type`
combines the alternatives by name in collections and branches. Shared
alternatives must agree on the type of their payload.

`missing.Some` is a well-typed integer expression, but its value is
undefined. The parser resolves `Some` in the enclosing scope and stores
the payload type in `Metadata::etype` on the projection. This keeps
the projection typed even after folding the subject to `None`. The pretty
printer uses `Metadata::variant_shorthand` to preserve the spelling.

## Operators

`active(answer, Some)` tests the tag and gives `true`. Both `answer.Some`
and `answer[Some]` use `RecordField` and give 42. A projection is defined
only when that alternative is active.

## Representations

The components representation uses a tag and one field per possible
alternative. Inactive fields take a canonical value. The packed representation
numbers the values of the alternatives consecutively. Both keep declaration
order and omit alternatives whose domains have size zero. This gives the
same tag indices when we channel between the two representations.

The original type still includes the omitted alternatives. Testing one with
`active` gives false. Selecting it gives an undefined value of the appropriate
type, so the usual rules for bubbles and `catchUndefined` apply.
