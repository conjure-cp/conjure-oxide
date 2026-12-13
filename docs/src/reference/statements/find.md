# Find Statements

Find statements define decision variables, the value of which is determined by the solver.

```essence
find a: int(0..10)
```

This is more useful once we start adding [`such that`](./such-that.md) constraints on the decision variable:

```essence
find a: int(0..10)
such that a = 2 + 4
$ a = 6
```

> [!Warning]
> The domain of a decision variable **must be finite**. The following is not valid:
>
> ```essence
> find a: int
> ```

<!-- more general than Essence docs (findAux?) -->

## BNF

```bnf
<FindStatement> ::= ("findAux" | "find") list(<VariableDeclaration>)
<VariableDeclaration> ::= list(<Identifier>) (":" <Domain> | "new type enum")
```
