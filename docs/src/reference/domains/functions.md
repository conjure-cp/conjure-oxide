# Functions

A function is a binary relation on two sets, from elements of an input domain to elements of an output codomain.

## Function Domains

```essence
given a: function (injective) bool --> bool
given b: function (maxSize 10, surjective) int(0..) --> set of int
```

### Function Attributes

#### Size

| Attribute | Domain     | Description                                                       |
| --------- | ---------- | ----------------------------------------------------------------- |
| `size`    | `int(0..)` | The exact number of mappings for which the function is defined.   |
| `minSize` | `int(0..)` | The minimum number of mappings for which the function is defined. |
| `maxSize` | `int(0..)` | The maximum number of mappings for which the function is defined. |

A range of sizes may be specified using `minSize x, maxSize y`. Using contradicting values for the attribute values may result in an empty domain.

#### Partial vs Total

| Attribute | Domain | Description                                                                 |
| --------- | ------ | --------------------------------------------------------------------------- |
| `total`   | `bool` | If set, the function is defined for every possible input in the domain set. |

#### In/Sur/Bijectivity

| Attribute    | Domain | Description                                                                                                                |
| ------------ | ------ | -------------------------------------------------------------------------------------------------------------------------- |
| `injective`  | `bool` | If set, every element of the function's domain (input) maps to a unique element of its codomain (output).                  |
| `surjective` | `bool` | If set, every element of the function's codomain (output) maps from at least one element in the function's domain (input). |
| `bijective`  | `bool` | If set, the function is both injective and surjective.                                                                     |

## Function Literals

Instead of being defined programmatically (e.g. `f(x) = x + 1`), functions are defined by providing a list of mappings from inputs to outputs.

```essence
letting factors be function (1 --> {1}, 2 --> {1, 2}, 3 --> {1, 3}, 4 --> {1, 2, 4})

letting months be new type enum { ... }
letting daysInMonth be function (January --> 31, February --> 28, March --> 31, ...)
```

Functions may not supply more than one output per input. To get around this, we can define a function which returns a set of possible outputs for any given input.

```essence
letting sqrt be function (1 --> {1, -1}, 4 --> {2, -2})
```

## Function Operations

### Function Application

User-defined functions can be applied just like built-in functions.

```essence
given myFunc: function int --> int
find b: int(1..10) such that b = myFunc(3)
```

### `image`

> ```essence
> image(f: function T --> V, x: T): V
> ```
>
> Returns the application of function `f` to value `x` (i.e. `apply(f, x) = f(x)`).
>
> ```essence
> letting isOdd be function (1 --> true, 2 --> false, 3 --> true, 4 --> false)
> letting a be image(isOdd, 3)
> $ a = true
> ```

### `imageSet`

> ```essence
> imageSet(f: function T --> V, x: T): set of V
> ```
>
> Applies function `f` to value `x`, returning `{f(x)}` if `f(x)` is defined, or `{}` otherwise.
>
> ```essence
> letting myFunc be function (1 --> 2)
> letting a be imageSet(myFunc, 1)
> letting b be imageSet(myFunc, 3)
> $ a = {2}, b = {}
> ```

### `preImage`

> ```essence
> preImage(f: function T --> V, x: V): set of T
> ```
>
> Applies the function `f` in reverse.
>
> Returns the set containing every value `y` for which `f(y) = x`.
>
> ```essence
> letting square be function (2 --> 4, -2 --> 4, 3 --> 9, -3 --> 9)
> letting a be preImage(square, 4)
> $ a = {2, -2}
> ```

### `inverse`

> ```essence
> inverse(f1: function T --> V, f2: function V --> T): bool
> ```
>
> Returns true if functions `f1` and `f2` are the inverse of each other.
>
> ```essence
> letting addOne be function (1 --> 2, 2 --> 3, 3 --> 4)
> letting subtractOne be function (4 --> 3, 3 --> 2, 2 --> 1)
> letting a be inverse(addOne, subtractOne)
> $ a = true
> ```

### `defined`

> ```essence
> defined(f: function T --> V): set of T
> ```
>
> Returns the set of domain values for which function `f` is defined.
>
> ```essence
> letting isOpenOnDay be function (
>   1 --> true, 2 --> true, 3 --> false, 4 --> true,
>   5 --> true, 6 --> false, 7 --> false,
> )
> letting a be defined(isOpenOnDay)
> $ a = {1, 2, 3, 4, 5, 6, 7}
> ```

### `range`

> ```essence
> range(f: function T --> V): set of V
> ```
>
> Returns the set of codomain values which function `f` can output.
>
> ```essence
> letting daysInMonth be function (
>   1 --> 31, 2 --> 28, 3 --> 31, 4 --> 30,
>   5 --> 31, 6 --> 30, 7 --> 31, 8 --> 31,
>   9 --> 30, 10 --> 31, 11 --> 30, 12 --> 31,
> )
> letting a be range(daysInMonth)
> $ a = {28, 30, 31}
> ```

### `restrict`

> ```essence
> restrict(f: function T --> V, domain: domain in T): function T --> V
> ```
>
> Returns a sub-function of `f` which has its mapping restricted to values in `domain`.
>
> ```essence
> letting sqrt be function (1 --> 1, 4 --> 2, 9 --> 3, 16 --> 4, 25 --> 5)
> letting sqrtReduced be restrict(sqrt, int(1..10))
>
> letting a be sqrt(16)
> $ a = 4
> letting b be sqrtReduced(16)
> $ b is not defined!
> ```

## BNF

```bnf
<FunctionDomain> ::= "function" ["(" list(<FunctionAttribute>) ")"] <Domain> "-->" <Domain>

<FunctionAttribute> ::= "size" <Expression.Integer>
                      | "minSize" <Expression.Integer>
                      | "maxSize" <Expression.Integer>
                      | "total"
                      | "injective"
                      | "surjective"
                      | "bijective"

<FunctionLiteral> ::= "function" "(" [list(<FunctionLiteralPair>)] ")"
<FunctionLiteralPair> ::= <Expression> "-->" <Expression>
```
