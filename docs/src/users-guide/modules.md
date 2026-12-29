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

## Choosing a solution

`find r be M` chooses one solution. Use `active(r,SAT)` to check
whether there is one. If there is, `r.SAT` is its record. Otherwise
`r` is `variant { UNSAT }` and accessing `r.SAT` is undefined.
For example, `catchUndefined(r.SAT.total, 0)` returns 0 when there
is no pair. Two separate choices can pick different pairs.

Use `findAux r be M` if the choice itself should be hidden. We count
two assignments as one solution if they differ only in auxiliaries.
The solution record also omits lettings that depend on those
auxiliaries. A satisfiable module with no visible fields has one
solution, `record {}`.

When solving a model on the command line, `--show-auxiliaries` shows
one assignment to its auxiliaries and the corresponding values of
their dependent lettings. It leaves the number of solutions unchanged.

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

The native parser expands queries into finite comprehensions and
constraints. Each local decision needs finite bounds. The expansion can
be large, particularly for nested queries and objectives. The pretty
printer shows the expanded model. Recursive applications, circular
imports and dominance relations inside modules are unsupported.
