# Problem Specification

A problem specification in Essence is composed of a list of [statements](statements/statements.md).

```essence
letting addOne be function (
  0 --> 1, 1 --> 2, 2 --> 3, 3 --> 4
)
given a: int(0..3)
find b: int (1..4)
such that b = addOne(a)
```

Statements can declare [decision variables](statements/find.md), [parameters](statements/given.md), or [aliases](statements/letting.md). They can also post [constraints](statements/such-that.md), [parameter conditions](statements/where.md), and [dominance relations](statements/dominance-relations.md).

[Branching](statements/branching.md) statements are yet to be supported.

## Whitespace and Style

Essence ignores whitespace when parsing. This means several statements may be placed on a single line, or one statement may be spaced across several; it is up to the user to determine what is most readable.

```essence
given
  a: int(0..5),
  b: int(3..)

find c: bool such that c = ((a * b) % 2 = 0)
```

## Comments

Single-line comments begin with a `$` character. Any text following this character will be ignored.

```essence
$ this is a comment

letting a be 1    $ this is also a comment
```

_Essence does not currently support multi-line comments._

## Parameter Files

A parameter file is an Essence file containing [`letting`](statements/letting.md) statements **only**. Passing a parameter file to Conjure Oxide will bind the parameter file's lettings to the respective [`given`](statements/given.md) statements in the problem specification.

```essence
$ problem.essence
given a: int(0..10)

$ params.essence
letting a be 5
```

If a parameter file contains a parameter value which either falls outside the parameter's domain or breaks a [`where`](statements/where.md) constraint, Conjure Oxide will return an error.

```essence
$ problem.essence
given a: int(0..10)

$ params.essence
letting a be 13   $ error!
```

## BNF

```bnf
<ProblemSpecification> ::= { <Statement> }
<SingleLineComment> ::= "$" `.*`
```
