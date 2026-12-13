# Given Statements

Given statements assign values to identifiers from a parameter file. This allows the re-use of a single problem file with multiple sets of input parameters.

```essence
$ in problem specification
given x: int
given y: new type enum

$ in parameter file
letting x be 5
letting y be new type enum { Left, Right }
```

The domain of a parameter can be finite or infinite.

> [!NOTE]
> The given-enum syntax defers the specification of actual values of the enumerated type until instantiation (which can be in a parameter file).

## BNF

```bnf
<GivenStatement> ::= "given" list(<GivenVariableDeclaration>)
<GivenVariableDeclaration> ::= list(<Identifier>) ":" (<Domain>
                                                     | "new type enum")
```
