# Parameterised lettings

Suppose we want to say that we can get from vertex 1 to vertex 3 in two
steps. We can give names to the two expressions we need.

```essence
letting Vertex be domain int(1..4)
letting edges be {{1,2}, {2,3}, {3,4}}
letting adjacent(u, v) be {u,v} in edges
letting twoSteps(u, v) be
    exists w : Vertex . adjacent(u,w) /\ adjacent(w,v)

such that twoSteps(1,3)
```

We can also write `twoSteps(1, v be 3)` or `twoSteps(v be 3, u be 1)`.
Positional arguments come first. Supply each argument exactly once.
We use `be` to name an argument so that we can still pass a comparison
such as `x = 1` as a Boolean value.

## Which variable do we mean?

What happens if we replace the constraint above with the following one?

```essence
such that forAll w : int(2..4) . twoSteps(1,w)
```

We want to reach the vertex `w` chosen by the `forAll`. The `w` in the
definition of `twoSteps` is the intermediate vertex. We can see the
difference by calling the intermediate vertex `x`.

```essence
such that forAll w : int(2..4) .
    exists x : Vertex . {1,x} in edges /\ {x,w} in edges
```

The `edges` in `adjacent` always refers to the declaration in scope
where we defined it. The arguments refer to names in scope at the
application.

`conjure-oxide pretty` keeps both the definitions and the calls in the
model. Conjure expands a call when it needs its value or domain. For
example, expanding `twoSteps(1,3)` gives us an `exists` with two calls to
`adjacent`. Each of those calls can be expanded in turn.

## Domains as arguments and results

We can use a parameterised letting wherever we would write a domain.

```essence
letting Prefix(n :: int) be domain int(1..n)
letting Pair(D) be domain tuple(D,D)
letting Vector(n, D) be domain matrix indexed by [Prefix(n)] of D

find pairs : Vector(D be Pair(Prefix(5)), n be 3)
```

This gives us a matrix of three pairs of integers between 1 and 5.
We can tell from the definition of `Vector` that `n` is an integer and
`D` is a domain. For the same reason, `Pair(5)` is a type error.

## What do we check?

```essence
letting same(x, y) be x = y
letting isOne(x) be same(x,1)

such that isOne(1), same(true,true)
```

The two arguments of `same` need a common type. We check this
independently at each application. We can compare two Booleans even
though the definition of `isOne` compares integers. We cannot compare
an integer with a Boolean using `same(1,true)`.

We can give a parameter a type with `::`. For a value result we can
also use `:` to require membership of a domain.

```essence
letting double(i :: int) : int(1..10) be 2*i
letting x be catchUndefined(double(6), 0)
```

Here `x` is 0 because 12 is outside `int(1..10)`. The domain annotation
applies to the whole result. A parameter can only have a type annotation.

## Which fields do we need?

Suppose we write a letting for the cost of a solution. We might want
to use it for several models which have little else in common.

```essence
letting getCost(s :: record { cost : int }) be s.cost
letting Plan be domain record { cost : int, duration : int }
letting plan be record { duration = 3, cost = 7 }
letting total be getCost(plan)
```

We get 7. The argument has to supply at least the fields we ask for.
It keeps the other fields too. For example, if we return `s` we can
still read `duration` on the result.

For variants the rule goes the other way. Every possible alternative
of the argument has to be one the parameter accepts.

```essence
letting Maybe be domain variant { Some : int, None }
letting Result be domain variant { Some : int, None, Failed }
letting value(v :: Result) be match v {
    Some(n) --> n, None --> 0, Failed --> -1
}
find answer : variant { Some : int(1..3), None }
letting n be value(answer)
```

We can pass `answer` to `value` because it can only be `Some` or
`None`. If we change the parameter to `v :: Maybe`, we cannot pass
a value that might be `Failed`. The same rules apply to module
parameters.

## What if we don't use an argument?

```essence
letting first(x, y :: int) be x
letting xs be [10,20]
find i : int(1..3)
such that first(10, xs[i]) = 10
```

All three values of `i` are solutions. The constraint expands to
`10 = 10`, so we never need to look up `xs[3]`. We still check both
arguments. Replacing `xs[i]` with `true` gives a type error.

We also need to supply all the arguments of a parameterised letting
before passing its result to another one. We can pass an ordinary
Essence function as a value.

```essence
letting twice(f, x) be f(f(x))
letting successor be function(1 --> 2, 2 --> 3)
letting inc(x) be x+1
such that twice(successor,inc(0)) = 3
```

Writing `twice(inc,1)` would leave `inc` without its argument.
