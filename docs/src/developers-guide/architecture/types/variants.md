[//]: # (Author: Nicholas Davidson)
[//]: # (Last Updated: 23/04/2026)

# Variants
## What Are Variants
A variant domain stores key value domain pair fields. However, unlike a record, a variant literal can only use one of these fields at once. This field is referred to as active.

Variants contain a list of fields, with domains, which they can take. They are defined for both `GroundDomain` and `UnresolvedDomain`, and stored as `Variant(Vec<FieldEntry>)`.

The result of a variant is a single field value. As such the `AbstractLiteral` for variants is defined as `Variant(Moo<FieldValue<T>>)`. This AbstractLiteral type means variants can be represented explicitly.

## Operators

There is one special operator which is defined on only variants.

- `Active(v, f)` - Returns whether field f is currently the field active in variant v.

Selecting an alternative uses `RecordField`. The selection is defined when
the alternative is active.

## Note on Implementation

The components representation uses a tag and one field per possible
alternative. Inactive fields take a canonical value. The packed representation
numbers the values of the alternatives consecutively. Both keep declaration
order and omit alternatives whose domains have size zero. This gives the
same tag indices when we channel between the two representations.

The original type still includes the omitted alternatives. Testing one with
`active` gives false. Selecting it gives an undefined value of the appropriate
type, so the usual rules for bubbles and `catchUndefined` apply.
