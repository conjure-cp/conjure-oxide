# Branching Statements

> [!CAUTION]
> **This is not yet implemented in Conjure Oxide!**

Branching statements specify the search order during constraint satisfaction.

```essence
$ first branch on x, then y, then z
branching on [x,y,z]
```

Branching order may also be specified in terms of boolean expressions.

```essence
find solution: set of int(0..10)
$ first branch on solutions containing 3, then 5.
branching on [3 in solution, 5 in solution]
```

> [!NOTE]
> A problem specification can contain **at most one** branching statement.

## BNF

```bnf
<BranchingStatement> ::= "branching" "on" "[" list(<Identifier> | <Expression.Boolean>) "]"
```

TODO differentiating between boolean expressions and identifiers? \
TODO mixing identifiers and booleans? \
TODO pareto?
