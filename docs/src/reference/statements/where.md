# Where Statements

Where statements post conditions on the parameters of the problem specification.

```essence
$ require a to be even
given a: int
where a % 2 = 0
```

If these conditions are not met by the values in the parameter file, Conjure Oxide will return an error.

> [!WARNING]
> Where statements cannot refer to decision variables.

## BNF

```bnf
<WhereStatement> ::= "where" list(<Expression.Boolean>)
```
