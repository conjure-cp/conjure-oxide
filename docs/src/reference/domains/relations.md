# Relations

A relation is effectively a set of tuples which relate elements of different domains.

- Every tuple in the relation must have the same arity and internal domains.
- If a relation is binary (arity 2) we can also add additional attributes to define properties of the relation.

## Relation Domains

Relations are declared using the `relation` specifier.

```essence
$ binary relations
given a: relation of (int * bool)
given b: relation (partialOrder) of (int(1..2) * int(1..2))

$ n-ary relation
given c: relation of (int * int * int)
```

### Relation Attributes

> [!NOTE]
> In this section `A ~ B` denotes "A is related to B", and `A !~ B` denotes `!(A ~ B)`.

#### Size

| Attribute | Domain     | Description                                   |
| --------- | ---------- | --------------------------------------------- |
| `size`    | `int(0..)` | The exact number of tuples in the relation.   |
| `minSize` | `int(0..)` | The minimum number of tuples in the relation. |
| `maxSize` | `int(0..)` | The maximum number of tuples in the relation. |

A range of sizes may be specified using `minSize x, maxSize y`.

#### Reflexivity

Only applicable to relations of domain `D * D`.

| Attribute     | Domain | Description               |
| ------------- | ------ | ------------------------- |
| `reflexive`   | `bool` | For all `a`, `a ~ a`.     |
| `irreflexive` | `bool` | For all `a`, `a !~ a`.    |
| `coreflexive` | `bool` | If `a ~ b`, then `a = b`. |

#### Symmetry

TODO binary and categorisation

| Attribute       | Domain | Description                             |
| --------------- | ------ | --------------------------------------- |
| `symmetric`     | `bool` | If `a ~ b`, then `b ~ a`.               |
| `antiSymmetric` | `bool` | If `a ~ b` and `a != b`, then `b !~ a`. |
| `aSymmetric`    | `bool` | If `a ~ b`, then `b !~ a`.              |

#### Transitivity

TODO binary and categorisation

| Attribute      | Domain | Description                                                                           |
| -------------- | ------ | ------------------------------------------------------------------------------------- |
| `transitive`   | `bool` | If `a ~ b` and `b ~ c`, then `a ~ c`.                                                 |
| `Euclidean`    | `bool` | If `a ~ b` and `a ~ c`, then `b ~ c`.                                                 |
| `total`        | `bool` | For every pair `a` and `b`, `a ~ b` or `b ~ a`.                                       |
| `connex`       | `bool` | For every pair `a` and `b` where `a != b`, `a ~ b` or `b ~ a`.                        |
| `serial`       | `bool` | Every element of the first domain must be related to an element of the second domain. |
| `equivalence`  | `bool` | Equivalent to `reflexive, symmetric`.                                                 |
| `partialOrder` | `bool` | Equivalent to `reflexive, antiSymmetric`.                                             |

## Relation Literals

A relation literal is written as a list of tuples, which relates elements in the same tuple together.

```essence
$ binary relation literals
letting a be relation ((true, false), (false, true))
letting b be relation ((true, 3), (false, 5))

$ n-ary relation literals
letting c be relation ((1, 1, 0), (1, 0, 1), (0, 1, 1))

```

## BNF

```bnf
<RelationDomain> ::= "relation" ["(" list(<RelationAttribute>) ")"] "of" "(" <RelationDomainList> ")"
<RelationDomainList> ::= <Domain> [{ "*" <Domain> }]

<RelationAttribute> ::= "size" <Expression.Integer>
                      | "minSize" <Expression.Integer>
                      | "maxSize" <Expression.Integer>
                      | "reflexive"
                      | "irreflexive"
                      | "coreflexive"
                      | "symmetric"
                      | "antiSymmetric"
                      | "aSymmetric"
                      | "transitive"
                      | "total"
                      | "connex"
                      | "Euclidean"
                      | "serial"
                      | "equivalence"
                      | "partialOrder"
                      | "leftTotal"
                      | "rightTotal"
                      | "linearOrder"
                      | "weakOrder"
                      | "preOrder"
                      | "strictPartialOrder"

<RelationLiteral> ::= "relation" "(" [list(<RelationLiteralTuple>)] ")"
<RelationLiteralTuple> ::= "(" list(<Expression>) ")"
```
