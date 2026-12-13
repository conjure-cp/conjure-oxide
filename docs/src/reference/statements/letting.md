# Letting Statements

Letting statements assign a value or domain to an [identifier](/docs/src/reference/identifiers.md).

## Value Declaration

Value declarations assign a concrete value to an identifier.

```essence
letting x be y + z
letting a, b be 1    $ a <- 1, b <- 1
```

## Domain Declaration

Domain declarations assign a domain specifier to an identifier.

```essence
letting d be domain set of int(-10..10)
```

This identifier may then be used in place of the specified domain, e.g.

```essence
find mySet: d
such that [...]
```

## Enumerated Type Declaration

Declares a new [enumerated type](../domains/enumerated-types.md).

```essence
letting direction be new type enum {North, East, South, West}
find x,y : direction
such that x != y
```

<!-- TODO: Enumerated types support equality, ordering, and successor/predecessor operators; they do not support arithmetic operators -->

## Unnamed Type Declaration

Declares a new [unnamed type](../domains/unnamed-types.md).

```essence
letting a be new type of size 5
```

The members of an unnamed type cannot be referred to individually. Typically constraints are posted using quantified variables over the whole domain.

## BNF

```bnf
<LettingStatement> ::= "letting" list(<LettingVariableDeclaration>)
<LettingVariableDeclaration> ::= list(<Identifier>) "be" (<Expression>
                                                        | <DomainDeclaration>
                                                        | <EnumDeclaration>
                                                        | <UnnamedTypeDeclaration>)
<DomainDeclaration> ::= "domain" <Domain>
<EnumDeclaration> ::= "new type enum" "{" list(<Identifier>) "}"
<UnnamedTypeDeclaration> ::= "new type of size" <Expression>
```
