# Arithmetic Expressions

| Syntax                   | Operation          |
| ------------------------ | ------------------ |
| `a + b`                  | Addition           |
| `a - b`                  | Subtraction        |
| `a * b`                  | Multiplication     |
| `a / b`                  | Integer division   |
| `a ** b`                 | Exponent           |
| `a % b`                  | Modulo (remainder) |
| `-a`                     | Negation           |
| `\|a\|`                  | Absolute           |
| `a!` (or `factorial(a)`) | Factorial          |

> [!NOTE]
> If `a` is not divisible by `b`, the result is rounded down to the nearest integer.
>
> The value of `x / 0` is undefined for all `x`.
>
> _TODO: what is supposed to happen with division by zero?_

## BNF

```bnf
<ArithmeticExpr> ::= <BinaryArithExpr>
                   | <NegativeExpr>
                   | <AbsValueExpr>
                   | <FactorialExpr>

<BinaryArithExpr>  ::= <Expression.Integer> ("+" | "-" | "*" | "/" | "%" | "**") <Expression.Integer>
<NegativeExpr>     ::= "-" <Expression.Integer>
<AbsValueExpr>     ::= "|" <Expression.Integer> "|"
<FactorialExpr>    ::= <Expression.Integer> "!"
                       | "factorial" "(" <Expression.Integer> ")"
```
