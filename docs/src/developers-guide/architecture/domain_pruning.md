# Domain pruning

Before the first rewrite rule runs, `tighten_domains_from_constraints` in
`crates/conjure-cp-core/src/domain_tightening.rs` looks for necessary conditions on decision
variables. This can make an infinite domain finite in time for representation selection.

```essence
given nums : set of int
find x : set of int
such that x subsetEq nums, |x| > 0, sum(x) = 0
```

With `letting nums be {-7,-3,-2,9000,5,8}`, every member of `x` must be one of those
six integers. The declaration becomes

```essence
find x : set (minSize 1, maxSize 6) of int(-7, -3..-2, 5, 8, 9000)
```

The original constraints stay in the model. For example, if `nums` were a decision
variable, the two sets could have the same element domain and still violate the
subset constraint. Keeping a predicate such as `x % 2 = 0` also avoids representing
a large interval as millions of singletons.

## Propagation

The pass starts with asserted conjuncts. It records which declarations each
constraint reads and revisits those constraints when a declaration changes.
For example, `x = y + 1` and `y in {3,5}` imply `x` is between 4 and 6 even
when the equality appears first. An implication gives no unconditional bound on
its consequent. A universal constraint on elements can narrow their domain,
but the collection might be empty, so it cannot impose a bound on an unrelated find.

Each update intersects the inferred restriction with the declaration, preserving
representation preferences. A bound on function keys can narrow a partial function.
A total function must keep its declared domain because every key requires a mapping.
Boolean and unnamed types have no syntax for restricting the domain to a single value.
Their constraints remain available to the solver.

An empty element domain can still admit an empty collection. For example, if
`x` is a `set of int(1..)` and `x subsetEq {-2,-1}`, the only solution is
`x = {}`. The same applies to `|x| = 0`. In both cases the representation
can skip enumerating the integers. The predicate `i in {}` is false for
every `i`. Inside a universal quantifier it still permits an empty source.

Integer operations use sorted, disjoint ranges with optional endpoints. The pass
drops an arithmetic bound if it overflows. For `n` initial conjuncts, it processes
at most `16 * n` queue entries. This keeps cycles such as `x < y, y <= x` from
forcing a scan across a huge interval.

The pass can infer a uniform bound on all matrix elements symbolically. For
individual cell sizes, it materialises at most 4096 index tuples and requires
consistent sizes for every cell before specialising the matrix.

## Inspecting the result

The first model in a rule trace shows the declarations after tightening. To see
the subset-sum example, run the following from the repository root.

```sh
case_dir=test-suite/tests/exhaustive/optimisations/domain-tightening/subset-sum
conjure-oxide solve "$case_dir/input.essence" "$case_dir/input.param" \
    --no-run-solver --rule-trace trace.txt
sed '/^--$/q' trace.txt
```

The exhaustive cases in `test-suite/tests/exhaustive/optimisations/domain-tightening`
check complete solution sets. The custom cases in `test-suite/tests/custom/domain-tightening`
check the trace, the representations of individual matrix rows and the handling of large ranges.

## Expression domains

Forward inference computes a domain for an expression from its operands.
Use `conjure-oxide pretty --output-format expression-domains input.essence`
to inspect these domains.

### Sets and functions

For a set intersection, common elements must belong to both element domains.
For a union, either domain can supply a member. The bounds on the result also
depend on the cardinalities of the operands and their possible overlap.

For a function `f`, the cardinality of `defined(f)` is the number of mappings.
A total function uses every key. An injection uses at most as many keys as
there are possible images. A surjection needs at least one key per possible
image. A bijection satisfies both conditions. If different keys can share an
image, the size of `range(f)` can be smaller than the number of mappings.

### Sequence operators

Both `s subsequence t` and `s substring t` imply `|s| <= |t|`.
The pass propagates this inequality in both directions and restricts the
possible values of elements of `s` to those allowed in `t`.

```essence
find s : sequence (minSize 3, maxSize 5) of int(1..10)
find t : sequence (minSize 2, maxSize 4) of int(1..5)
such that s subsequence t
```

Both sequences now have length 3 or 4 and take values in `int(1..5)`.

### Cardinality

The size of a matrix counts entries on its first axis. A set cannot be larger
than its element domain, and a relation cannot have more rows than the product
of its column capacities. Multisets need an occurrence bound or an explicit
size bound to obtain a finite maximum from a nonempty finite element domain.
When a capacity is unknown, explicit size bounds still apply.
