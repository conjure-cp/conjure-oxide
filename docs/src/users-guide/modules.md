# Modules and imports

A module gives a name to a model. We can ask questions about its
solutions inside another model.

```essence
letting Pairs(n) be module {
    letting limit be n
    find x, y : int(1..limit)
    letting total be x+y
    such that x < y
}

letting M be Pairs(3)
letting sums be { s.total | s <- solve(M, all) }

find r be M
such that r.SAT.total = 4
```

There are three pairs, (1,2), (1,3) and (2,3). We can read `M.limit`
directly. To read `total` we need a particular pair. Here `sums` is
`{3,4,5}` and the constraint on `r` picks (1,3).

## Asking about solutions

| Expression | Result for the example |
| --- | --- |
| `solve(M, sat)` | `true` |
| `solve(M, count)` | `3` |
| `solve(M, all)` | A set of three records with fields `x`, `y` and `total` |

We can pass a module to a [parameterised letting](parameterised_lettings.md).

```essence
letting exactly(M, k) be solve(M, count) = k
letting unique(M) be exactly(M, 1)
such that unique(Pairs(2))
```

A module can refer to earlier declarations in the enclosing model.
For each assignment to the enclosing decisions we get a separate
question. If the module has an objective, we count and return all
solutions tied for the optimum for that assignment.

## When do we solve the module?

Like a parameterised letting, a module keeps its definition and the
arguments supplied at each use. `pretty` prints the calls. Conjure
checks their types and expands a call when it needs its value. For
example, with `letting first(x,y) be x`, evaluating
`first(7, solve(M, count))` gives 7 without counting any solutions.

We can make a different modelling choice for each `solve` call.

* `fold` expresses the question as finite comprehensions and constraints
  in the enclosing model.
* `separate` runs the selected solver on a fresh copy of the local
  problem. If a few inputs vary, we can tabulate the answer for each
  assignment. The inputs include references to enclosing declarations.

The compact heuristic favours a separate search when the inputs are
known and folds queries that depend on an enclosing decision. Use
`-v` to see the choices, or `--heuristic i` to choose interactively.

For example, save the following three lines as `counts.essence`.

```essence
letting M be module { find x : int(1..4) findAux z : int(1..5) such that x >= 2 }
find a, b : int(0..9)
such that a = solve(M, count), b = solve(M, count)
```

Both counts are 3. We can fold the first query and run a separate
search for the second.

```sh
conjure-oxide -v --module-query fold --module-query 3:36=separate solve counts.essence
```

The location is the line and column of the `s` in `solve`, counting
from 1. We can also specify a file, e.g. `counts.essence:3:36=separate`.
Each location overrides the default. A call in an imported file has
the location of the call in that file. With the interactive heuristic,
answer 1 to fold a query or 2 to solve it separately.

Separate searches run while we translate the model. This also applies
when we print the translation with `solve --no-run-solver`. Use
`--module-query fold` to inspect the translation with all the queries
in the enclosing model.

If we use a named query in a `where` condition and later in a
constraint, we make the choice once. Separate searches can reuse a
complete answer for the same problem and input values. The outer
solution limit never truncates a count or a set of solutions. A timeout
in a separate search is an error.

When a top-level constraint says `solve(M, count) >= 2`, folding can
introduce two auxiliary witnesses. They must be optimal if the module
has an objective and must differ on a visible decision. For a constraint
like `|{s.p[1] | s <- solve(M, all)}| >= 2` it is the two values of
`p[1]` that must differ. We currently use this rule for small literal
lower bounds (one to four) when we can check the projection is defined.
A separate use of the count still gets the exact value.

## Choosing a solution

`find r be M` chooses one solution. Use `active(r,SAT)` to check
whether there is one. If there is, `r.SAT` is its record. Otherwise
`r` is `variant { UNSAT }` and accessing `r.SAT` is undefined.
For example, `catchUndefined(r.SAT.total, 0)` returns 0 when there
is no pair. Two separate choices can pick different pairs.

We can also [match on the two alternatives](matching.md#two-ways-to-write-a-variant).

```essence
letting chosenTotal be match r {
    SAT(s) --> s.total,
    UNSAT  --> 0
}
```

The patterns `variant { SAT = s }` and `variant { UNSAT }` mean the
same thing. Here the type of `r` supplies the two alternative names.

Use `findAux r be M` if the choice itself should be hidden. We count
two assignments as one solution if they differ only in auxiliaries.
The solution record also omits lettings that depend on those
auxiliaries. A satisfiable module with no visible fields has one
solution, `record {}`.

The command line prints the same fields as a solution record. For
example, consider this model.

```essence
find x, y : int(1..3)
such that x != y
letting z be x+y
minimising z

findAux a : int(0..10)
letting b be a+1
```

With `-n all` we get two optimal solutions. The values of `(x,y,z)`
are `(1,2,3)` and `(2,1,3)`. We print `z` because it depends on the
decisions `x` and `y`. A letting that depends only on parameters or
constants is not a solution field.

With `--show-auxiliaries` we also print one value of `a` and the
corresponding value of `b` for each solution. We still get two solutions.

## Importing a model

Save the following as `lib/pairs.essence`.

```essence
given n : int(1..10)
find x, y : int(1..n)
such that x < y
```

In a model alongside the `lib` directory we can write

```essence
import "lib/pairs.essence" as Pairs
find r be Pairs(n be 3)
such that r.SAT.x + r.SAT.y = 4
```

Paths are relative to the file containing the import. The imported
file has its own scope. Its givens supply the parameters in declaration
order, so `Pairs(3)` works too. An argument outside a given's domain
makes the module unsatisfiable. A failed `where` condition makes the
instance invalid. Imports are private. A file can explicitly export an
imported module by giving it a name with `letting`.

## Current limits

Each local decision needs finite bounds. Folding nested queries or
objectives can make a large model. Tabulation can mean many solver
calls. For example, a set of ten possible edges gives us 1024 graphs.
Automatic choices limit tabulation to 256 combinations of inputs.
Choosing `separate` explicitly allows larger tables and requires
enumerable input domains.

Recursive applications, circular imports and dominance relations
inside modules are unsupported.
