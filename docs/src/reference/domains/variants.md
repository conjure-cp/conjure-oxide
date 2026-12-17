# Variants

A variant domain stores named domain pair fields.

However, unlike a [record](./records.md), a variant literal can only use _one of these fields at once_. This field is referred to as **active**.

## Variant Domains

Variants are declared using the `variant` specifier, followed by the list of possible active fields.

```essence
given a: variant { first: bool, second: int(0..10), third: set of int }
```

## Variant Literals

Defining a variant literal involves specifying its active field.

```essence
letting a be variant { second = 5 }
```

<!--
> [!NOTE]
> Variant literals has no non-active fields, unless they are specified by a domain annotation.
>
> ```essence
> letting A be domain variant { first: bool, second: int(0..10), third: set of int }
> letting a be variant { second = 5 }
> ```
-->

## Variant Operations

### `active`

> ```essence
> active(v: variant, f: identifier): bool
> ```
>
> Returns true if field `f` is currently the field active in variant `v`.
>
> ```essence
> letting V be domain variant { first: bool, second: int(0..10), third: set of int }
> letting a: V be variant { second = 5 }
>
> letting isFirstActive be active(a, first)
> $ isFirstActive = false
>
> letting isSecondActive be active(a, second)
> $ isSecondActive = true
> ```

## BNF

```bnf
<VariantDomain> ::= "variant" "{" list(<NameDomainPair>) "}"
<NameDomainPair> ::= <Identifier> ":" <Domain>

<VariantLiteral> ::= "variant" "{" <NameValuePair> "}"
<NameValuePair> ::= <Identifier> "=" <Expression>
```
