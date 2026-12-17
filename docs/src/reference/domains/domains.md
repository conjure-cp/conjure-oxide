# Domains

A **domain** is the discrete set of values that a variable or expression can take.

An instantiation of a domain is known as a **literal**. A literal is a representation of _one_ specific value of a domain.

| Type                              | Domain                            | Literal                          |
| --------------------------------- | --------------------------------- | -------------------------------- |
| [Boolean](primitives.md#booleans) | `bool`                            | `true` or `false`                |
| [Integer](primitives.md#integers) | `int` or `int(0..5)`              | `-5` or `0` or `3`               |
| [Tuple](tuples.md)                | `(int, bool, bool)`               | `(1, false, true)`               |
| [Set](sets.md)                    | `set of int`                      | `{ 1, 2, 3 }`                    |
| [Multi-set](multisets.md)         | `mset of int`                     | `mset(3, 1, 2, 2, 3, 3)`         |
| [Matrix](matrices.md)             | `matrix indexed by [int] of bool` | `[true, false, true, false]`     |
| [Function](functions.md)          | `function int --> int`            | `function (0 --> 1, 1 --> 2)`    |
| [Record](records.md)              | `record { a: int, b: bool }`      | `record { a = 3, b = true }`     |
| [Variant](variants.md)            | `variant { a: int, b: bool }`     | `variant { a = 5 }`              |
| [Relation](relations.md)          | `relation of (int * int)`         | `relation ((1, 3), (2, 5))`      |
| [Sequence](sequences.md)          | `sequence of int`                 | `sequence (1, 2, 3)`             |
| [Partition](partitions.md)        | `partition from int(1..3)`        | `partition({1, 2}, {3})`         |
| [Permutation](permutations.md)    | `permutation of int(1..5)`        | `permutation((1, 2, 3), (4, 5))` |
| [Enum](enumerated-types.md)       | `new type enum`                   | `new type enum { Left, Right }`  |
| [Unnamed](unnamed-types.md)       | `new type of size 5`              | N/A                              |

## BNF

```bnf
<Domain> ::= <Identifier>
           | <BoolDomain>
           | <IntDomain>
           | <TupleDomain>
           | <MatrixDomain>
           | <RecordDomain>
           | <VariantDomain>
           | <SetDomain>
           | <MultiSetDomain>
           | <SequenceDomain>
           | <FunctionDomain>
           | <RelationDomain>
           | <PartitionDomain>
           | <PermutationDomain>

<Literal> ::= <Constant>
            | <SetLiteral>
            | <MultiSetLiteral>
            | <SequenceLiteral>
            | <TupleLiteral>
            | <MatrixLiteral>
            | <FunctionLiteral>
            | <RelationLiteral>
            | <PartitionLiteral>
            | <PermutationLiteral>
            | <RecordLiteral>
            | <VariantLiteral>
```
