# Choosing a value with `if` and `match`

Suppose we pay a fee to the worker assigned to a task. If the task is
unassigned we pay a penalty, which is higher for urgent tasks.
We can use a `match` expression to distinguish the two cases and
give a name to the assigned worker. In the second case we can use
an `if` expression to choose the penalty.

```essence
letting Task be domain variant { Assigned : int(1..2), Unassigned }
letting fee be function(1 --> 4, 2 --> 7)

letting cost(t, urgent) be match t {
    Assigned(w) --> fee(w),
    Unassigned  --> if urgent then 20 else 10
}

find task : Task
find urgent : bool
letting amount be cost(task, urgent)
```

Each arm has a pattern on the left of `-->` and an expression on
the right. We use the same arrow as in the definition of `fee`.
When `task` is `Assigned(2)`, `w` stands for 2 and the amount is 7.
When it is `Unassigned`, the amount is 20 for an urgent task and 10
otherwise. We get six solutions, one for each combination of `task` and
`urgent`. Each includes `amount`.

## Two ways to write a variant

We can use the same syntax to construct a value and to take it apart.
For example, `cost(Assigned(2), true)` and
`cost(variant { Assigned = 2 }, true)` both give us 7.

| What we want to do | Short form | Explicit form |
| --- | --- | --- |
| Assign the task to worker 2 | `Assigned(2)` | `variant { Assigned = 2 }` |
| Bind the worker in a pattern | `Assigned(w)` | `variant { Assigned = w }` |
| Match any assigned task | `Assigned(_)` | `variant { Assigned = _ }` |
| Construct or match an unassigned task | `Unassigned` | `variant { Unassigned }` |

The [domain declaration](quick-start.md#constructing-records-and-variants)
tells us that `Assigned` takes an integer and `Unassigned` takes no
argument. We can use either form in a `match` arm, a comprehension
generator or a quantified expression.

We can also match on the result of [solving a module](modules.md).
Suppose we call the result `r` and the solution includes a value
called `cost`. In `match r { SAT(s) --> s.cost, UNSAT --> 0 }`, `s` is the
solution record.

## Which arm do we take?

Suppose the first worker charges double for urgent tasks.

```essence
letting revisedCost(t, urgent) be match t {
    Assigned(w) where urgent /\ w = 1 --> 2 * fee(w),
    Assigned(w)                       --> fee(w),
    _                                 --> if urgent then 20 else 10
}
```

We try the arms in order. The first one whose pattern matches and
whose `where` condition holds gives the result. A name bound by a
pattern is local to the condition and the expression after `-->`.
The condition can depend on decisions.

`_` matches any value and binds nothing. `Assigned(_)` matches any
assigned task. We can also take a value apart more than once, as in
`Some(Assigned(w))`. A bare alternative such as `Unassigned` at the
start of an arm has the empty tuple as its payload. Inside `Some(x)`,
`x` binds the payload. Write `Some(Unassigned(_))` to test for the
inner alternative.

A name declared as a member of an enumerated type tests for that
value, including inside a pattern. For example, if `Red` is a colour,
`(Red,x)` binds only `x`. We cannot also declare a variant alternative
called `Red` in the same scope.

A name can occur as a binding only once in a pattern. To test for
equal values, write `(x,y) where x = y`.

We can catch some mistakes just by comparing two patterns. If we put
`Assigned(w)` before `Assigned(1)`, we report an error. Every task
assigned to worker 1 would already have matched the first arm. This
also catches duplicate patterns. In `revisedCost` the first arm has
a guard, so we can still reach the second one.

We only check for a single earlier arm without a guard that covers
the later pattern. We do not try to prove that several arms between
them cover it, or that a guard always holds.

We can use implication (`->`) in the guard, in the result, or in
both. For example,

```essence
Assigned(w) where urgent -> w = 1 --> fee(w) <= 7
```

checks the fee if the task is assigned and either it isn't urgent or
we have assigned it to worker 1.

## Matching other values

A record pattern only tests the fields we mention. Suppose we have
a solution with fields `cost` and `duration`. To collect the costs we
can write `[c | record { cost = c } <- solutions]`. To count the
solutions of cost 1 we can write `sum record { cost = 1 } in solutions . 1`.
Both patterns ignore `duration`. This also works inside a larger
pattern, for example `SAT(record { cost = 1 })`.

When we construct a record we still supply every field of a declared
record type. Comparing two records with `=` compares all the fields.

For other values a literal with no bindings or wildcards tests equality. For example,
`{2,1}` matches `{1,2}`. A pattern containing bindings or wildcards
also says which positions to inspect.

```essence
find s : set (size 2) of int(1..3)
letting code be match s {
    {2,x} --> x,
    {2,1} --> 0,
    {x,y} --> 10*x + y
}
```

Suppose `s` is `{1,2}`. The first arm asks for the *smaller* member
to be 2, so we skip it. The second arm tests equality with `{2,1}`
and gives us 0. For `{2,3}` we get 3 from the first arm and for
`{1,3}` we get 13 from the last. To test for 2 in either position
use `2 in s`.

The same rule applies inside a larger pattern. For example,
`({2,1},x)` matches `({1,2},7)` and binds `x` to 7. In
`({2,y},x)` we would be asking for 2 to be the smaller member, so
this pattern fails on the same pair.

The value we match can itself be a literal containing decisions. Suppose
`a` and `b` are integers. If they are equal, `{a,b}` has just one member
and matches `{x}`. The multiset `mset(a,b)` still matches `mset(x,y)`,
with both names bound to the same integer.

Now consider `function(a --> 1, b --> 2)`. If `a = 3` and `b = 1`,
the pattern `function(k --> x, l --> y)` gives us `k = 1`, `x = 2`,
`l = 3` and `y = 1`. The keys determine the order. If `a = b`, the
two mappings disagree and the function is undefined. Even a final
`_` cannot match it.

| Pattern | What it matches |
| --- | --- |
| `-2`, `true`, `Red` | An integer, Boolean or member of an enumerated type |
| `(x,_)` | A pair, binding its first component |
| `record { b = x, a = y }` | A record with at least the fields `a` and `b`, in either order |
| `[x,y]` | A two-entry matrix in index order. Write `[x,y; int(0..1)]` to require specific indices |
| `sequence(x,y)` | A sequence of length two, in sequence order |
| `{x,y}` | A two-element set in increasing order |
| `mset(x,y)` | Two occurrences in non-decreasing order, so `x` and `y` can be equal |
| `function(k --> x, l --> y)` | Two mappings in key order |
| `relation((a,b),(c,d))` | Two rows in tuple order |
| `partition({x},{y,z})` | Two parts in Essence set order, with the elements of each part in increasing order |
| `permutation((x,y,z))` | One non-trivial cycle, starting at its least member and following its images |

A collection pattern with bindings or discards gives the exact
number of entries. In a matrix, `[x,y]` binds the two entries in
index order, even if the indices are 3 and 4. The closed pattern
`[1,2]` includes the usual indices 1 and 2 in the equality test.
Write `[1,2; int(3..4)]` to test for those entries at 3 and 4.
We can also leave the upper bound open, as in `[x,y; int(3..)]`.

In a permutation we omit fixed points and order the cycles by their
least members. For example, `permutation((2,3,1))` and
`permutation((1,2,3))` are equal. Matching either of them against
`permutation((x,y,z))` gives `x = 1`, `y = 2` and `z = 3`.
Reversing the direction of the cycle would swap `y` and `z`.

In a partition we compare parts by their occurrence vectors, with `false`
before `true`. For instance, `partition({1,3},{2})` matches the pattern
above with `x = 2`, `y = 1` and `z = 3`.

For an unnamed type we can test equality but cannot write `x < y`.
When taking a set of unnamed values apart, we bind them in the order
in which the members are numbered in a solution, e.g. `Person_1` before
`Person_2`. These names are for solution output. In the model we can
bind the members to names of our own. Use a sequence or a tuple if the
positions have a meaning in the model.

For a pair of integers in a set or multiset, the two bindings are
the minimum and maximum. In general, finding the members in order
may mean considering every possible member of the collection. This
can be expensive, e.g. for a set of functions. If we only want to
count the members of a set, `{_,_}` just tests the cardinality.

## Which values do we quantify over?

Suppose we have three tasks. We have assigned two of them and would
like to know who is doing the work.

```essence
letting Task be domain variant { Assigned : int(1..2), Unassigned }
letting tasks be [Assigned(2), Unassigned, Assigned(1)]
letting workers be [w | Assigned(w) <- tasks]
```

We get `[2,1]`. We try the pattern against each task in turn.
The second one doesn't match, so we leave it out. We can use `w` in
the rest of the comprehension, e.g. `[w | Assigned(w) <- tasks, w > 1]`
gives us `[2]`.

Suppose row `w` of a matrix `jobs` lists the jobs worker `w` can do.
We can use `w` in a later generator.

```essence
letting jobs be [[10,20],[30,40]]
letting allJobs be [j | Assigned(w) <- tasks, j <- jobs[w,..]]
```

We get `[30,40,10,20]`. We take worker 2's row first, skip the
unassigned task, then take worker 1's row.

We can use the same patterns in quantified expressions. Suppose we
pay the two workers 4 and 7 respectively.

```essence
letting fee be function(1 --> 4, 2 --> 7)
letting wages be sum Assigned(w) in tasks . fee(w)
letting cheapest be min Assigned(w) in tasks . fee(w)
letting mostExpensive be max Assigned(w) in tasks . fee(w)
letting withinBudget be forAll Assigned(w) in tasks . fee(w) <= 7
letting stillToDo be exists Unassigned in tasks . true
```

The wages come to 11, the cheapest assignment costs 4 and the most
expensive costs 7. Both Booleans are true. If all three tasks were
unassigned, the sum would be 0 and `withinBudget` would still be true.
There would be no assignment to take the minimum or maximum of.

We can group patterns just as we group names. For example,
`[x+y | Assigned(x), Assigned(y) <- tasks]` is short for
`[x+y | Assigned(x) <- tasks, Assigned(y) <- tasks]`. This gives us
`[4,3,3,2]`. Each name in the group must be distinct. A later
qualifier can [shadow an earlier name](command-line-guide/logging.md#warnings-about-shadowed-names).
A call to an existing predicate before the comma is a guard.

As usual `t <- tasks` binds a name to each whole task. `Unassigned`
above is a known alternative with no payload, so it tests for that
alternative. We can also write `variant { Unassigned }`. Both work
in the body of a parameterised letting, e.g.
`letting count(ts) be sum Unassigned in ts . 1`. Then `count(tasks)`
gives us 1. `Assigned(_)` tests for an assignment without naming the
worker.

A pattern also works with a domain. For instance, these are the
two-element subsets of `int(1..3)` written as pairs.

```essence
letting pairs be {(x,y) | {x,y} : set of int(1..3)}
```

We get `{(1,2),(1,3),(2,3)}`. The empty set, the singletons and
the set of all three integers don't match. There is only one way to
take each remaining set apart.

When we ask Conjure Oxide to print a model, a generator pattern may
appear as a fresh name and a filter. For instance, it can print
`[w | Assigned(w) <- tasks]` as
`[t.Assigned | t <- tasks, active(t,Assigned)]`. The two expressions
give the same list.

## What if the value is undefined?

Suppose we change the second line of the first model to
`letting fee be function(1 --> 4)`. We can still tell when the task is
assigned to worker 2. We have chosen the first arm, and it is `fee(2)`
that is undefined. We do not try the next arm.

We now get four solutions. The [value letting](quick-start.md#value-lettings)
for `amount` has to have a value in each solution. If we want to budget
30 for worker 2 regardless of urgency, we can change the last line of
the model.

```essence
letting amount be catchUndefined(cost(task,urgent), 30)
```

This gives us all six solutions again. Applying `catchUndefined`
to `amount` in a constraint would be too late.

A match is also undefined if no arm applies, or if the value we are
matching is undefined. In the latter case even a final `_` cannot
give us a result.

The usual rules for undefinedness apply. If `task` is unassigned,
`match task { Assigned(w) --> w } = 1` is false and its negation is
true. A Boolean match such as `match task { Assigned(w) --> w = 1 }`
is itself false in that case.

An `if` expression always has an `else`. We check the types of both
branches, just as we check all the arms of a match. Only the selected
expression needs to be defined. For example, `if x = 0 then 0 else 10/x`
gives 0 at `x = 0`.

The `else` branch extends as far as it can. Compare

```essence
if urgent then 20 else 10 + 2
(if urgent then 20 else 10) + 2
```

The first gives 20 or 12. The second gives 22 or 12.
