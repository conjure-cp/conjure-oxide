# Statements

A statement is a unit of code which modifies the constraint model in some way. This may be:

- Adding a new decision variable
- Declaring a new concrete value
- Adding a constraint

## Declarations

A declaration gives **meaning** to an identifier.

- [`letting`](./letting.md) statements assign **values**.
- [`given`](./given.md) statements are assigned values by a **parameter file**.
- [`find`](./find.md) statements introduce **decision variables** whose value the solver must determine.

> [!NOTE]
> Identifiers have to be declared before use, so forward references aren't allowed. Apart from that rule, statements can appear in any order.

## Constraints

A constraint restricts the solution space by **requiring some condition be met**.

- [`where`](./where.md) statements impose constraints on **parameter values**.
- [`such that`](./such-that.md) constraints impose constraints on **decision variables**.
- [`dominance relation`](./dominance-relations.md) constraints specify the requirements for one solution to be **better than another**.

## BNF

```bnf
<Statement> ::= <DeclarationStatement>
              | <SuchThatStatement>
              | <WhereStatement>
              | <ObjectiveStatement>
              | <BranchingStatement>

<DeclarationStatement> ::= <FindStatement>
                         | <GivenStatement>
                         | <LettingStatement>
```
