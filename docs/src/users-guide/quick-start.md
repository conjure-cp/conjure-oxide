# Quick Start Guide to Running your first Essence Model

This guide walks you through running your first Essence model with Conjure Oxide.

## Your First Problem

Once you have gone through the [installation](installation.md) process and got Conjure Oxide on your computer you can solve your first problem.

Suppose you want to find two numbers `x` and `y` so that they add up to 15 and the difference between them is 3. The mathematicians will immediately reach for their simultaneous equations and start doing arithmetic.

\\[ x + y = 15 \\]
\\[ x - y = 3 \\]

We, however, take the lazier approach.

Create a file called `my_problem.essence` with the following content:

```essence
find x : int(1..20)
find y : int(2..20)

such that x + y = 15,
          x - y = 3
```

In your terminal run this command:

```bash
$ conjure-oxide solve my_problem.essence
```


**Expected output:**

```
$ Solution: 000001
language Essence 1.3

letting x be 9
letting y be 6
```

We see that this indeed satisfies our constraints with \\[ 9 + 6 = 15 \\] and \\[9 - 6 = 3\\]

## Understanding the structure of the problem specification

The first two lines are where we declare our *decision variables*. These are the things which we want to find.

These are declared as:
```
find <name> : <domain>
```
Where the domain tells Conjure Oxide what type and specifically what values the variable could possibly take on.

The last statement contains our constraints as a comma-separated list of boolean expressions.

The goal of Conjure Oxide is to give you values for all of your decision variables, within the allowed domains, that also make all of the boolean expressions evaluate to true.

## Understanding What Conjure Oxide did

Conjure Oxide transformed your high-level Essence model through several steps:

1. **Parsing** - Your Essence file was parsed into an internal AST
2. **Rule Application** - Backend-specific rules transformed the model
3. **Solving** - The transformed model was sent to the solver
4. **Solution Extraction** - The solver's output was converted back to Essence format

Want to see exactly what rules were applied? Check out the [Logging guide](command-line-guide/logging.md).

If you are curious about more complex models, you can check out the models that we use to test Conjure Oxide, available in the `test-suite/tests/exhaustive` directory of the repository.

## Counting occurrences

Suppose we want exactly two threes and one five in a matrix of four integers.

```essence
find xs : matrix indexed by [int(1..4)] of int(1..6)
such that globalCardinality(xs, function(3 --> 2, 5 --> 1))
```

The remaining entry can be 1, 2, 4 or 6. The function gives a non-negative count
for each value we want to constrain. Use `atLeast` or `atMost` with the same
arguments for lower or upper bounds. List each key once.

The counts themselves can be decision variables. In a magic sequence, the entry
at position `i` tells us how often `i` occurs in the sequence.

```essence
letting n be 7
find x : matrix indexed by [int(0..n-1)] of int(0..n-1)
such that globalCardinality(x, function(i --> x[i] | i : int(0..n-1)))
```

## Matching part of a row

Suppose we want either `x = 2` and `z = 4`, or `y = 5`. We can give
`shortTable` a set of partial functions, one for each alternative.

```essence
find x, y, z : int(1..5)
such that
    shortTable(sequence(x,y,z), {
        function(1 --> 2, 3 --> 4),
        function(2 --> 5)
    })
```

Each function maps positions, starting at 1, to the required values.
The positions must be known when we generate the solver model. The
values can be decision variables.
The first row leaves position 2 unconstrained. The second leaves positions
1 and 3 unconstrained. An empty function matches every input, whereas
an empty set of rows matches none.

We can also supply the rows as a parameter of domain
`set of function int(1..3) --> int(1..5)`.

## Updating older models

| Old spelling | Write instead |
| --- | --- |
| `gcc(xs, [3,5], [2,1])` or `gccweak(xs, [3,5], [2,1])` | `globalCardinality(xs, function(3 --> 2, 5 --> 1))` |
| `atleast(xs, [2,1], [3,5])` | `atLeast(xs, function(3 --> 2, 5 --> 1))` |
| `atmost(xs, [2,1], [3,5])` | `atMost(xs, function(3 --> 2, 5 --> 1))` |
| `shortTable(xs, {{(1,2),(3,4)}})` | `shortTable(xs, {function(1 --> 2, 3 --> 4)})` |
| `allDiff(xs)` | `allDifferent(xs)` |
| `allDiffExcept(xs, 0)` | `allDifferentExcept(xs, 0)` |
| `negative_table(xs, rows)` | `negativeTable(xs, rows)` |
| `catchUndef(e, d)` | `catchUndefined(e, d)` |
| `xs <lex ys` or `xs <=lex ys` | `xs < ys` or `xs <= ys` |

Matrix comparisons use lexicographic order. The same change applies to `>` and `>=`.

## Membership of a domain

```essence
letting Vertex be domain int(1..5)
letting Edge be domain set (size 2) of Vertex
find e : set of int(1..6)
such that e in Edge, 1 in e
```

There are four possible edges. We can pair 1 with any of 2, 3, 4 or 5.
In `e in Edge` we check the whole set against a domain. It must have
two elements and both must be in `Vertex`. In `1 in e` we look for
an element of the set. Writing `1 in Edge` would be a type error.

We can also write the domain directly. Here `x in Vertex` and
`x in int(1..5)` mean the same thing.

## Type annotations

What is the type of `{}`? We can supply the missing information.

```essence
letting empty be ({} :: set of int)
find x : int(1..3)
such that !(x in empty), (x :: int) = x
```

All three values of `x` are solutions. A type annotation adds no
constraint. It can still tell Conjure which representation to use,
as in `s :: set (representation packed) of int`.

We check the type of the expression in both `e :: T` and `e : D`.
For example, `letting bad be (5 :: bool)` is a type error even if
we never use `bad`.

For matrices we also check the number of axes. For instance
`[[1]]` has two axes and `[1]` has one. We can use
`[] :: matrix indexed by [int,int] of int` for an empty matrix with
two axes. The literal on its own tells us nothing about the rows.

## Domain annotations

What is the difference between `a : D` and `a in D`? The first
gives us the value of `a`, provided it belongs to `D`. The second
asks a question. Its answer is a Boolean.

Try the following two constraints in turn with `find b : bool`.

```essence
such that (b : bool)
```

```essence
such that b in bool
```

The first model has one solution. Both `true` and `false` are in
the domain, so the constraint is just `b`. The second model has
two solutions. In particular `false in bool` is true.

With `find x : int(1..6)`, `x : Vertex` is still an integer.
We can use it in a comparison, as in `(x : Vertex) = 3`.
If all we want to ask is whether `x` is a vertex we can write
`such that x in Vertex`.

`x : Vertex` also requires `x` to be in the domain `Vertex`. Where
does this constraint go?

```essence
letting Vertex be domain int(1..5)
letting edges be {{1,2}, {2,6}}
find x : int(1..6)
such that !({x : Vertex, 2 : Vertex} in edges)
```

We can write the constraint out in full.

```essence
such that !(x in Vertex /\ 2 in Vertex /\ {x,2} in edges)
```

In particular, 6 is a solution. The annotated value is undefined
when we use 6 as a vertex, so the membership test is false. We
negate the whole test, including the conditions on the vertices.

What if the annotated expression occurs in a comprehension?

```essence
find x : int(1..6)
such that sum([((2*i) : int(1..10)) | i : int(1..6), i <= x]) >= 30
```

The only solution is 5. For smaller values of `x` the sum is too
small. At 5 we omit the last term altogether. At 6 we include it
and 12 is outside the domain, so the sum is undefined. We can use
`catchUndefined` around the sum to supply a value in that case.

## Value lettings

How many solutions does the following model have?

```essence
find x, y : int(0..3)
letting z be x/y
```

There are 12. A letting at model level must have a value, even if we
never use its name. Here the declaration of `z` requires `y != 0`. Adding
`catchUndefined(z, 0)` somewhere else is too late.

What if we want all 16 assignments? We can write
`letting z be catchUndefined(x/y, 0)`. We also get 16 assignments
with `letting b be x/y = 1`. When `y = 0` the comparison is false,
so we have a value for `b`.

What if we put the letting inside a comprehension?

```essence
find k : int(0..1)
letting xs be [i | i : int(1), letting z be 1/k]
```

Both values of `k` are solutions. A local letting filters the
current entry. At `k = 0` the division is undefined so `xs` is `[]`.
At `k = 1` we get `[1]`. This is just like writing
`[i | i : int(1), k != 0]`. We get the same answers if we use
`catchUndefined(z, 0)` in the result, since the filter has already
removed the entry at `k = 0`. To keep it we can put the default in
the definition of `z`.

A collection must have a value for each entry we keep. In
`letting xs be [1/(6-i) | i : int(1..6), i <= x]` we can have
`x = 5` since we leave out the last entry.

## Category checking

We can write the following model.

```essence
find k : int(1..5)
find x : int(1..k)
```

We can choose `x` from `int(1..5)` and constrain it to be at most
`k`. What if we use the same domain to index a matrix?

```essence
find k : int(1..5)
find a : matrix indexed by [int(1..k)] of bool
```

We need to know the indices when we instantiate the model. This
is a category error. The type of `k` is fine, but its value depends
on a decision. Changing `find k` to `given k` makes the model legal.

A `where` condition also needs to be known at instantiation time.
We check this before simplifying the expression, so `where true \/ k = 1`
still gives a category error if `k` is a decision. Introducing
`letting n be k` and using `n` in place of `k` makes no difference.

## Finite domains

```essence
find x : int(1..)
such that x <= 10
minimising x
```

We can establish a finite domain for `x` before rewriting the
model. We start with the lower bound 1 and get the upper bound
10 from the constraint.

What if we leave out the constraint? We can still see that the
minimum would be 1. Conjure rejects the model because it cannot
establish an upper bound for `x`. The same applies if we write
`b -> x <= 10` and `b` is free to be false.

How many values are there in `tuple(int(), int)`? None. There is
no possible first component. There is one value in
`tuple()`. We can also have an empty matrix, for example
`matrix indexed by [int()] of int`. We don't need an upper or lower
bound on the entries as there are no entries.

We need a finite domain for each `find` and `findAux`, even if
we never use the variable. We also need a finite set of candidates
for a quantifier or a comprehension. We can still write
`x in int(1..)` to ask whether `x >= 1`. We do not enumerate
the integers to answer this question.

## Saturating sums

What is the value of this expression?

```essence
min([2, sum([2147483647, 1])])
```

It is 2. The sum is too large to fit in a signed 32-bit integer,
but we only need to count up to 2 here.

```essence
find x : int(0..1)
letting n be sum([1, 1, x])
find exact : int(0..3)
find two : bool
such that
    n >= 2,
    two <-> (n = 2),
    exact = n
```

For `n >= 2` we can stop counting at 2. For `n = 2` we need to count
up to 3. Otherwise, how would we know whether the third term took
us past 2? We can use a different cap for each occurrence of `n`.
The two solutions still have `exact = 2` and `exact = 3`.

We can cap a partial sum when we know that the remaining terms
are non-negative. Consider `min([3, sum([5, -3])])`. If we had
stopped at 3 we would have got the wrong answer.

We still need every term to be defined. For instance,
`min([2, sum([2, 1/i])])` is undefined when `i = 0`.

## Empty records

How many solutions does this model have?

```essence
find r : record {}
```

Just one, with `r` equal to `record {}`. There is one way of choosing
values for no fields. So `{record {}}` is a singleton set.

## Constructing records and variants

Suppose we want to record an answer when we have one. We can use a
variant with two alternatives. One carries an integer and the other
has no value to supply.

```essence
letting Maybe be domain variant { Some : int(1..42), None }
letting first be Some(42)
letting second be None
```

We can also write `variant { Some = 42 }` and `variant { None }`.
Both spellings work in [patterns](matching.md#two-ways-to-write-a-variant) too.

```essence
letting asInt(v) be match v {
    Some(n) --> n,
    None    --> 0
}
letting a be asInt(variant { Some = 42 })
letting b be asInt(None)
```

We get `a = 42` and `b = 0`. We could equally have written the two
patterns as `variant { Some = n }` and `variant { None }`.

We declare the names before using either spelling. The choice of
capital letters is up to us. If we had declared `some` and `none`,
we would write `some(42)` and `none`.

We can put the answer in a record.

```essence
letting Entry be domain record { question : int, answer : Maybe }
letting entry be record { question = 1, answer = Some(42) }
```

We give a value of the right type for each field, in any order.
The names of fields and alternatives share a scope with all our other
declarations. For example, we cannot also declare a variable called
`answer` here. A name in an inner scope can shadow an outer name.
Use [`--warn-shadows`](command-line-guide/logging.md#warnings-about-shadowed-names)
to see where this happens.

Two records can have a field in common. Two variants can have an
alternative in common. Each occurrence of the name must have the same
type. For example, we can add a third possibility to our answers.

```essence
letting Result be domain variant { Some : int(1..10), None, Failed }
letting Reply be domain variant { Yes, No }
letting answers be [Some(1), Yes]
```

Both occurrences of `Some` carry an integer. The bounds can differ.
Changing `int` to `bool` would be an error.

What is the type of `answers`? We only use two alternatives, so the
elements have type `variant { Some : int, Yes }`. We do not have to
declare a domain with that particular combination of alternatives.
The same rule applies to the results of `if` and `match`.

## Omitting the domain of a variant alternative

Suppose we can assign a task to one of two workers or leave it unassigned.
Only the first alternative needs a worker number.

```essence
find task : variant { Assigned : int(1..2), Unassigned }
```

`Unassigned` is shorthand for `Unassigned : tuple()`. The empty tuple
has exactly one value, so there are three possible values for `task`.
We can test whether the task is unassigned with `active(task,Unassigned)`.
We can write the three values as `Assigned(1)`, `Assigned(2)` and
`Unassigned`. In the longer spelling, `variant { Unassigned }` is
shorthand for `variant { Unassigned = tuple() }`.

What if an alternative has no values?

```essence
find r : variant { None, Some : int(1..0) }
```

There is just one solution, `variant { None }`. We know that
`active(r,Some)` is false, and `catchUndefined(r[Some], 7)` gives us 7.
With `Some : record { x : int(1..0) }` we still have one solution.
With `Some : record {}` we have two, since `record {}` has one value.

## Selecting a field

Suppose that when a task is assigned we want to know the worker and
the days they will be working on it.

```essence
find task : variant {
    Assigned : record { worker : int(1..2), days : set of int(1..7) },
    Unassigned
}
such that task.Assigned.worker = 1
```

We can still write `task[Assigned][worker]`. Both expressions are
undefined when the task is unassigned. If `days` were a matrix we
could write `task.Assigned.days[2]` to get its second entry.

Which dot ends a quantifier?

```essence
forAll x in a.b . c
forAll x in a . b.c
```

In the first case we quantify over `a.b` and in the second over `a`.
A selection dot touches both the expression and the field name.
Leave a space on at least one side of the separator. A line break
or a comment counts too. This applies after a guard and to `sum`,
`min` and `max` as well.

```essence
forAll x in G.vertices, x.selected . x.weight > 0
sum x in G.vertices . x.weight
```

If you have `forAll x in xs.P(x)` in an existing model, write
`forAll x in xs . P(x)`. Ranges such as `int(1..7)` are unchanged.

## Enums and matrices in simplified JSON

Suppose we have the following model in `costs.essence`.

```essence
letting Colour be new type enum {Red, Green}
given costs : matrix indexed by [Colour] of int(1..9)
find x : Colour
such that costs[x] = 3
```

We can give the costs in `costs.json` using the names of the colours as keys.

```json
{"costs":{"Green":5,"Red":3}}
```

```bash
conjure-oxide --solver minion solve --output-format=json costs.essence costs.json
```

This gives `[{"x":"Red"}]`. We could equally have used `{"costs":[3,5]}`.
The first entry is for `Red` as it comes first in the declaration of `Colour`.

On input we accept either an array in index order or an object with a key for
each index. On output we use an array for a single contiguous range of integers.
For other index domains we use an object, as we do for functions.

| Index domain | JSON output | Also accepted on input |
| --- | --- | --- |
| `int(-1..0)` | `[3,5]` | `{"-1":3,"0":5}` |
| `int(2,10)` | `{"2":3,"10":5}` | `[3,5]` |
| `bool` | `{"false":3,"true":5}` | `[3,5]` |
| `Colour` | `{"Red":3,"Green":5}` | `[3,5]` |

We make this choice independently for each dimension. For example, a matrix
indexed by `[Colour, int(0..1)]` might give `{"Red":[3,5],"Green":[4,6]}`.

We can also leave the choice of colours to the parameter file. Replace
the first line of the model with `given Colour new type enum`. In an
Essence parameter file we write `letting Colour be new type enum {Red, Green}`.
The corresponding JSON parameter file is

```json
{"Colour":["Red","Green"],"costs":{"Red":3,"Green":5}}
```

For an unnamed type, e.g. `letting U be new type of size 2`, we use the same
names as in an Essence solution, `"U_1"` and `"U_2"`. This also applies to
function keys and matrix indices.

## Asking for several optimal solutions

How many solutions does this model have?

```essence
find x, y : int(1..3)
such that x != y
maximising x+y
```

There are six pairs of different numbers. The maximum sum is 5
and there are two ways of achieving it. If we save the model in
`pairs.essence` we can ask for both.

```sh
conjure-oxide solve pairs.essence -n all
```

With an objective, `-n` (or `--number-of-solutions`) counts optimal
solutions. By default we get one of `(2,3)` and `(3,2)`. With `-n 2`
we get both. With `-n 3` we still get just those two. Adding
`findAux b : bool` gives us two witnesses for each pair. We still
count the pair once.

What if we also want to see the improving solutions?

```sh
conjure-oxide solve pairs.essence -n 2 --keep-intermediate-solutions
```

Suppose the solver finds `(1,2)`, `(1,3)` and `(2,3)`, in that order.
We get those three followed by `(3,2)`. The first two improvements
don't count towards the limit. The first optimum, `(2,3)`, counts
once. With `-n 1` we get the first three. If the solver finds an
optimum straight away there are no earlier improvements to print.

For a satisfaction problem we count feasible solutions. With a
dominance relation we count undominated solutions.

## Running with Different Solvers

`--solver` takes `minion`, `sat`, or `z3`.

How a model is *expressed* for the chosen solver is separate from which solver it is. SAT has no
integers, so each integer variable is encoded into Booleans as `direct`, `order`, or one of four
binary forms -- `twos_complement`, `sign_magnitude`, `offset` (the distance from the domain minimum)
or `rank` (the position among the allowed values); Z3 has integers but two theories to hold them in, `lia` or `bv`. Both are
representation choices made per declaration, exactly like choosing `occurrence` or `explicit` for a
set, and both are steered with `--heuristic` (see the modelling-choices guide). Variables in
different encodings are channelled together automatically where a constraint needs them to agree.

### Choosing a representation in the model

Any domain can carry a representation preference, written as an attribute straight after the
domain's first word. Oxide uses the preferred representation when it applies to the declaration.
Otherwise the heuristic chooses from the available representations.

```essence
find a : int(representation order, 1..4)
find s : set (representation occurrence) of int(1..9)
find m : matrix (representation components) indexed by [int(1..3)] of bool
find t : tuple (representation components, int(1..3), bool)
find r : record (representation packed) {x: int(1..3), y: bool}
find f : function (representation explicit, total) int(1..3) --> int(1..3)
```

`int` and `tuple` put the preference first inside their parentheses, because those already hold the
ranges or the member domains. Like `int()`, `int(representation order)` is empty. Use
`int(representation order, ..)` for the unbounded domain, as in `int` or `int(..)`. Every other
domain keeps it in the attribute list that follows the keyword (`matrix`, `record` and `variant`
take it as their only attribute). The interactive heuristic (`-hi`) prints each option in this
syntax, so a choice you make at the prompt can be pasted into the model to make it permanent.

### Uniform representation choices

Use `--channelling uniform` to choose one representation kind for each type family throughout
one model. All integers use the same encoding regardless of their bounds; all sets use the same
layout regardless of their element domains. Nested representation variables follow the same
policy. Matrix layout and integer encoding are separate choices.

```bash
cargo run -- solve --solver sat --channelling uniform --heuristic i my_problem.essence
```

The interactive heuristic prompts once for each undecided type family. An incompatible domain is reported
rather than silently switching representation. `--channelling no` keeps the existing policy of
one representation per variable, and `yes` permits multiple channelled representations.

Exhaustive-test configurations can use `channelling = "uniform"` with `heuristic = "x"` to
exercise the available combinations without choosing independently for each integer variable.

### Branching order with Minion

Use `branching on` to put some finds first in the search order.

```essence
find x, y : bool
branching on [y]
```

With `--minion-varorder static`, Minion branches on `y` first and then on `x`.
Asking for all solutions gives all four assignments. An empty list leaves
both finds in the search.

Change `find x, y : bool` to two declarations to enumerate only `y`.

```essence
findAux x : bool
find y : bool
branching on [y]
```

This gives two solutions. Minion finds one value of `x` for each value of `y`.

We can branch on an expression as well. For example, to try values for
the second entry of a matrix first, we can write

```essence
find x : matrix indexed by [int(1..2)] of bool
branching on [x[2]]
```

With static variable ordering the first two solutions have `x[2] = false`.
We still get all four solutions. A computed expression needs a finite
scalar domain and cannot depend on a `findAux` variable.

### SAT Solver

Use `--solver sat` and select a compiled backend with `--sat-backend cadical` or `--sat-backend batsat`.
