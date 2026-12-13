# Such That Statements

'Such that' statements restrict the space of possible solutions based on conditions.

```essence
find a: int(1..10)
such that a > 5, a < 8
```

## BNF

```bnf
<SuchThatStatement> ::= "such that" list(<Expression.Boolean>)
```
