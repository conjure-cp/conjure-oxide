# Boolean Expressions

| Syntax    | Operation   |
| --------- | ----------- |
| `a /\ b`  | And         |
| `a \/ b`  | Or          |
| `a -> b`  | Implication |
| `a <-> b` | Equivalence |
| `!a`      | Not         |

> [!NOTE]
> The truth values for operators are defined below.
>
> Binary operators:
>
> | `a` | `b` | `a /\ b` | `a \/ b` | `a -> b` | `a <-> b` |
> | --- | --- | -------- | -------- | -------- | --------- |
> | T   | T   | T        | T        | T        | T         |
> | T   | F   | F        | T        | F        | F         |
> | F   | T   | F        | T        | T        | F         |
> | F   | F   | F        | F        | T        | T         |
>
> Unary operators:
>
> | `a` | `!a` |
> | --- | ---- |
> | T   | F    |
> | F   | T    |

> [!TIP]
> `a <-> b` is logically equivalent to `a = b`, but can **only** be applied to boolean expressions.

## BNF

```bnf
<BoolExpr> ::= <NotExpr>
| <AndExpr>
| <OrExpr>
| <ImplicationExpr>
| <IffExpr>
| <FunctionalAndExpr>
| <FunctionalOrExpr>
| <QuantifierExpr>

<NotExpr> ::= "!" <Expression.Boolean>

<AndExpr> ::= <Expression.Boolean> "/\" <Expression.Boolean>

<OrExpr> ::= <Expression.Boolean> "\/" <Expression.Boolean>

<ImplicationExpr> ::= <Expression.Boolean> "->" <Expression.Boolean>

<IffExpr> ::= <Expression.Boolean> "<->" <Expression.Boolean>
```
