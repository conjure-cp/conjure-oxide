# Dominance Relation Statements

Objective statements transform the problem into an optimisation problem.

```essence
find a: set of int(0..10)
minimising |a|
```

> [!NOTE]
> A problem specification can contain **at most one** objective statement.

## Dominance Relations

(From Book) At a high level:

- Solve the model and obtain a solution.
- Add a new constraint that blocks any future solution dominated by that solution.
- Continue until no more solutions remain (or the user stops search).

TODO: not included in Essence docs

## BNF

```bnf
<ObjectiveStatement> ::= ("minimising" | "maximising") <Expression.Integer>
<DominanceRelation> ::= "dominance relation" <Expression.Boolean>
<ParetoExpression> ::= "pareto" "(" list(<ParetoItem>) ")"
<ParetoItem> ::= ("minimising" | "maximising") <Expression>
```
