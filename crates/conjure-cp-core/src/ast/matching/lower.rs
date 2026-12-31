//! Take a subject apart only when this match is demanded. No new decision
//! variables or constraints on the subject are introduced.

use super::{A, Arm, E, Literal, Name, Pattern as P, result_type};
use crate::ast::{
    Domain, DomainPtr, Metadata as M, Moo, ReturnType, collection_domains::capacity, eval_constant,
    literals::AbstractLiteralValue, matrix::bound_index_domains_of_expr, undefined_value,
};
use crate::into_matrix_expr;

fn and(mut tests: Vec<E>) -> E {
    match tests.len() {
        0 => true.into(),
        1 => tests.pop().unwrap(),
        _ => E::And(M::new(), Moo::new(into_matrix_expr![tests])),
    }
}

fn eq(a: E, b: E) -> E {
    E::Eq(M::new(), Moo::new(a), Moo::new(b))
}
fn image(value: &E, key: E) -> E {
    E::Image(M::new(), Moo::new(value.clone()), Moo::new(key))
}
/// A subpattern can bind an entire row. A partial index would
/// select a scalar. A slice preserves all remaining index domains.
fn matrix_entry(subject: &Moo<E>, position: E, dimensions: usize, filtered: bool) -> E {
    use crate::ast::SliceIndex;
    let subject = subject.clone();
    if filtered {
        if dimensions == 1 {
            return E::UnsafeIndex(M::new(), subject, vec![position]);
        }
        let mut indices = vec![SliceIndex::At(position)];
        indices.resize(dimensions, SliceIndex::Range(None, None));
        return E::UnsafeSlice(M::new(), subject, indices);
    }
    if dimensions == 1 {
        E::SafeIndex(M::new(), subject, vec![position])
    } else {
        let mut selectors = vec![Some(position)];
        selectors.resize(dimensions, None);
        E::SafeSlice(M::new(), subject, selectors)
    }
}
fn card(value: &E) -> E {
    E::Card(M::new(), Moo::new(value.clone()))
}
fn member(item: E, collection: &E) -> E {
    E::In(M::new(), Moo::new(item), Moo::new(collection.clone()))
}
fn count(terms: Vec<E>) -> E {
    E::Sum(M::new(), Moo::new(into_matrix_expr![terms]))
}
fn number(n: usize) -> E {
    i32::try_from(n)
        .expect("pattern length fits an Essence integer")
        .into()
}
fn conditional(test: E, yes: E, no: E) -> E {
    E::IfThenElse(M::new(), Moo::new(test), Moo::new(yes), Moo::new(no))
}

/// Candidates are individual members, never all possible sets, mappings
/// or partitions of the element domain.
fn ordered(domain: &DomainPtr) -> Option<Vec<Literal>> {
    let mut values: Vec<_> = domain.values().ok()?.collect();
    values.sort_by(Literal::essence_cmp);
    values.dedup_by(|a, b| a.essence_eq(b));
    Some(values)
}

/// Select a member by rank. The caller checks the exact cardinality.
/// In a collection of distinct members, the first of three entries cannot
/// be either of the last two candidates. The same argument applies at
/// both ends of the range, and often leaves a single possible value.
fn ranked(values: &[Literal], counts: &[E], rank: usize, len: usize, distinct: bool) -> Option<E> {
    fn search(
        values: &[Literal],
        counts: &[E],
        start: usize,
        end: usize,
        rank: usize,
        len: usize,
    ) -> E {
        if end - start == 1 {
            return values[start].clone().into();
        }
        let mid = start + (end - start) / 2;
        let left = search(values, counts, start, mid, rank, len);
        let right = search(values, counts, mid, end, rank, len);
        // At either extreme, only presence in the current half matters.
        if rank == 0 {
            conditional(present(&counts[start..mid]), left, right)
        } else if rank + 1 == len {
            conditional(present(&counts[mid..end]), right, left)
        } else {
            let prefix = count(counts[..mid].to_vec());
            let before = E::Gt(M::new(), Moo::new(prefix), Moo::new(number(rank)));
            conditional(before, left, right)
        }
    }
    fn present(counts: &[E]) -> E {
        let mut tests = counts
            .iter()
            .map(|e| match e {
                E::ToInt(_, test) => test.as_ref().clone(),
                _ => E::Gt(M::new(), Moo::new(e.clone()), Moo::new(0.into())),
            })
            .collect::<Vec<_>>();
        if tests.len() == 1 {
            tests.pop().unwrap()
        } else {
            E::Or(M::new(), Moo::new(into_matrix_expr![tests]))
        }
    }
    let (start, end) = if distinct {
        (rank, values.len().checked_sub(len)? + rank + 1)
    } else {
        (0, values.len())
    };
    (start < end).then(|| search(values, counts, start, end, rank, len))
}

#[derive(Default)]
struct Case {
    tests: Vec<E>,
    bindings: Vec<(Name, E)>,
}

impl Case {
    /// Return false for a known mismatch, and None if the domain of a
    /// projection is still waiting for a surrounding instantiation.
    fn visit(&mut self, pattern: &P, subject: &E) -> Option<bool> {
        if matches!(pattern, P::Wildcard) {
            return Some(true);
        }
        if let P::Bind(name) = pattern {
            self.bindings.push((name.clone(), subject.clone()));
            return Some(true);
        }
        if let Some(value) = eval_constant(subject) {
            return Some(pattern.accepts(&value.canonical_value(), &mut self.bindings));
        }
        if let E::IfThenElse(_, condition, yes, no) = subject
            && matches!(pattern, P::Compound(_) | P::List(_))
        {
            return self.choice(pattern, condition, yes, no);
        }
        // Project variants explicitly. Equality against a literal with
        // just one alternative would discard the other payload types.
        if !matches!(pattern, P::Compound(A::Variant(_)))
            && let Some(value) =
                pattern.literal_for(|| subject.try_return_type().unwrap_or(ReturnType::Unknown))
        {
            self.tests.push(eq(subject.clone(), value.into()));
            return Some(true);
        }
        if let P::List(items) = pattern {
            return self.matrix(items, None, subject);
        }
        let P::Compound(pattern) = pattern else {
            return None;
        };
        let field = |name: &Name| E::RecordField(M::new(), Moo::new(subject.clone()), name.clone());
        match pattern {
            A::Variant(p) => {
                if let E::AbstractLiteral(_, A::Variant(v)) = subject {
                    return if p.name == v.name {
                        self.visit(&p.value, &v.value)
                    } else {
                        Some(false)
                    };
                }
                if let Some(ReturnType::Variant(fields)) = subject.try_return_type()
                    && !fields.iter().any(|field| field.name == p.name)
                {
                    return Some(false);
                }
                self.tests.push(E::Active(
                    M::new(),
                    Moo::new(subject.clone()),
                    p.name.clone(),
                ));
                if !p.value.is_empty_tuple() {
                    return self.visit(&p.value, &field(&p.name));
                }
            }
            A::Record(ps) => {
                for p in ps {
                    if !self.visit(&p.value, &field(&p.name))? {
                        return Some(false);
                    }
                }
            }
            A::Tuple(ps) => {
                let entries = subject.tuple_entries();
                for (i, p) in ps.iter().enumerate() {
                    let value = entries
                        .as_ref()
                        .and_then(|v| v.get(i))
                        .cloned()
                        .unwrap_or_else(|| {
                            E::UnsafeIndex(M::new(), Moo::new(subject.clone()), vec![number(i + 1)])
                        });
                    if !self.visit(p, &value)? {
                        return Some(false);
                    }
                }
            }
            A::Matrix(ps, domain) => return self.matrix(ps, Some(domain), subject),
            A::Sequence(ps) => {
                self.tests.push(eq(card(subject), number(ps.len())));
                for (i, p) in ps.iter().enumerate() {
                    if !self.visit(p, &image(subject, number(i + 1)))? {
                        return Some(false);
                    }
                }
            }
            A::Set(ps) | A::MSet(ps) => {
                self.tests.push(eq(card(subject), number(ps.len())));
                // A pattern of discards asks only for the cardinality,
                // even when the element domain is very large.
                if ps.iter().all(|p| matches!(p, P::Wildcard)) {
                    return Some(true);
                }
                let domain = subject.domain_of()?;
                let multiset = matches!(pattern, A::MSet(_));
                let base = if multiset {
                    domain.as_mset()?.1
                } else {
                    domain.as_set()?.1
                };
                // The cardinality test guards both extrema even if the
                // domain permits the empty set. The first two positions
                // need no enumeration when there are at most two members.
                if ps.len() <= 2 && base.is_int() && !matches!(subject, E::Party(..)) {
                    if capacity(&base) == Some(0) {
                        return Some(false);
                    }
                    let collection = Moo::new(subject.clone());
                    for (i, p) in ps.iter().enumerate() {
                        let value = if i == 0 {
                            E::Min(M::new(), collection.clone())
                        } else {
                            E::Max(M::new(), collection.clone())
                        };
                        if !self.visit(p, &value)? {
                            return Some(false);
                        }
                    }
                    return Some(true);
                }
                let values = ordered(&base)?;
                if values.is_empty() || (!multiset && values.len() < ps.len()) {
                    return Some(false);
                }
                let counts: Vec<_> = values
                    .iter()
                    .map(|v| {
                        if multiset {
                            E::Freq(
                                M::new(),
                                Moo::new(subject.clone()),
                                Moo::new(v.clone().into()),
                            )
                        } else {
                            occurs(v, subject)
                        }
                    })
                    .collect();
                for (i, p) in ps.iter().enumerate() {
                    if matches!(p, P::Wildcard) {
                        continue;
                    }
                    if !self.visit(p, &ranked(&values, &counts, i, ps.len(), !multiset)?)? {
                        return Some(false);
                    }
                }
            }
            A::Function(ps) => {
                let defined = E::Defined(M::new(), Moo::new(subject.clone()));
                self.tests.push(eq(card(&defined), number(ps.len())));
                if ps
                    .iter()
                    .all(|pair| matches!(pair, (P::Wildcard, P::Wildcard)))
                {
                    return Some(true);
                }
                let keys = ordered(&subject.domain_of()?.as_function()?.1)?;
                if keys.len() < ps.len() {
                    return Some(false);
                }
                let counts: Vec<_> = keys.iter().map(|k| occurs(k, &defined)).collect();
                for (i, (k, v)) in ps.iter().enumerate() {
                    if matches!((k, v), (P::Wildcard, P::Wildcard)) {
                        continue;
                    }
                    let key = ranked(&keys, &counts, i, ps.len(), true)?;
                    if !self.visit(k, &key)? || !self.visit(v, &image(subject, key))? {
                        return Some(false);
                    }
                }
            }
            A::Relation(ps) => {
                self.tests.push(eq(card(subject), number(ps.len())));
                if ps.iter().flatten().all(|p| matches!(p, P::Wildcard)) {
                    return Some(true);
                }
                let rows = ordered(&Domain::tuple(subject.domain_of()?.as_relation()?.1))?;
                if rows.len() < ps.len() {
                    return Some(false);
                }
                let counts: Vec<_> = rows.iter().map(|row| occurs(row, subject)).collect();
                for (i, p) in ps.iter().enumerate() {
                    if p.iter().all(|p| matches!(p, P::Wildcard)) {
                        continue;
                    }
                    if !self.visit(
                        &P::Compound(A::Tuple(p.clone())),
                        &ranked(&rows, &counts, i, ps.len(), true)?,
                    )? {
                        return Some(false);
                    }
                }
            }
            A::Partition(ps) => return self.partition(ps, subject),
            A::Permutation(ps) => return self.permutation(ps, subject),
        }
        Some(true)
    }

    fn matrix(&mut self, ps: &[P], domain: Option<&DomainPtr>, subject: &E) -> Option<bool> {
        let (axis, rank, filtered) = if let Some(axes) = bound_index_domains_of_expr(subject) {
            (axes.first()?.clone(), axes.len(), false)
        } else {
            // The length of a filtered list depends on its guard. Test it
            // and let ordinary indexing select the retained entries.
            let (_, axes) = subject.domain_of()?.as_matrix()?;
            if !E::has_implied_list_domain(axes.first()?, ps.len()) {
                return None;
            }
            self.tests.push(eq(card(subject), number(ps.len())));
            (Literal::implied_list_domain(ps.len()), axes.len(), true)
        };
        if axis.length().ok()? != ps.len() as u64 {
            return Some(false);
        }
        if let Some(domain) = domain
            && !P::matches_axis(domain, ps.len(), &axis)?
        {
            return Some(false);
        }
        let source = Moo::new(subject.clone());
        for (p, key) in ps.iter().zip(axis.values().ok()?) {
            if matches!(p, P::Wildcard) {
                continue;
            }
            if !self.visit(p, &matrix_entry(&source, key.into(), rank, filtered))? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// A ranked member can be a choice between known values of
    /// different shapes. In particular an empty function carries no
    /// key domain. Match the choices before projecting their fields.
    fn choice(&mut self, pattern: &P, condition: &Moo<E>, yes: &E, no: &E) -> Option<bool> {
        let mut left = Self::default();
        let mut right = Self::default();
        let mut selected = match (left.visit(pattern, yes)?, right.visit(pattern, no)?) {
            (false, false) => return Some(false),
            (true, false) => {
                left.tests.push(condition.as_ref().clone());
                left
            }
            (false, true) => {
                right.tests.push(E::Not(M::new(), condition.clone()));
                right
            }
            (true, true) => {
                if !left.tests.is_empty() || !right.tests.is_empty() {
                    self.tests.push(conditional(
                        condition.as_ref().clone(),
                        and(left.tests),
                        and(right.tests),
                    ));
                }
                // The same names can be projected in a different
                // order, e.g. from a literal and a decision partition.
                let mut alternatives: crate::collections::HashMap<_, _> =
                    right.bindings.into_iter().collect();
                for (name, a) in left.bindings {
                    let b = alternatives.remove(&name)?;
                    self.bindings
                        .push((name, conditional(condition.as_ref().clone(), a, b)));
                }
                return Some(true);
            }
        };
        self.tests.append(&mut selected.tests);
        self.bindings.append(&mut selected.bindings);
        Some(true)
    }

    /// Disjoint nonempty sets compare in reverse order of their least
    /// members. Use the least member as the key for each part.
    fn partition(&mut self, ps: &[Vec<P>], subject: &E) -> Option<bool> {
        // A decision partition covers its universe. A literal such as
        // partition({x},{y}) only covers the actual values of x and y.
        let (literal, covers_domain) = subject.with_resolved(|e| match e {
            E::AbstractLiteral(_, A::Partition(rows)) => (Some(rows.clone()), false),
            E::Comprehension(..) => (None, false),
            _ => (None, true),
        })?;
        // Singleton parts are just the distinct points in reverse
        // order. No need to enumerate the possible participants.
        if let Some(rows) = &literal
            && rows.iter().all(|row| row.len() == 1)
            && ps.iter().all(|row| row.len() == 1)
        {
            let points = A::Set(rows.iter().flatten().cloned().collect());
            let pattern = A::Set(ps.iter().rev().flatten().cloned().collect());
            return self.visit(&P::Compound(pattern), &points.into());
        }
        let values = ordered(&subject.domain_of()?.as_partition()?.1)?;
        if values.len() < ps.len() {
            return Some(false);
        }
        let explicit = literal.map(|rows| {
            rows.into_iter()
                .map(|row| E::from(A::Set(row)))
                .collect::<Vec<_>>()
        });
        let party = |x: E| {
            // Select directly from the written parts. The last is
            // arbitrary if x is absent, so test membership below.
            if let Some((last, rest)) = explicit.as_ref().and_then(|ps| ps.split_last()) {
                rest.iter().rev().fold(last.clone(), |other, part| {
                    conditional(member(x.clone(), part), part.clone(), other)
                })
            } else {
                E::Party(M::new(), Moo::new(x), Moo::new(subject.clone()))
            }
        };
        let counts: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let group = party(v.clone().into());
                let first = and(values[..i]
                    .iter()
                    .map(|x| E::Not(M::new(), Moo::new(member(x.clone().into(), &group))))
                    .chain((!covers_domain).then(|| member(v.clone().into(), &group)))
                    .collect());
                E::ToInt(M::new(), Moo::new(first))
            })
            .collect();
        let parts = E::Parts(M::new(), Moo::new(subject.clone()));
        self.tests.push(eq(card(&parts), number(ps.len())));
        for (i, p) in (0..ps.len()).rev().zip(ps) {
            let key = if i == 0 && covers_domain {
                E::from(values.first()?.clone())
            } else {
                ranked(&values, &counts, i, ps.len(), true)?
            };
            if !self.visit(&P::Compound(A::Set(p.clone())), &party(key))? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Start each nontrivial cycle at the least unused moved point.
    /// Following the images preserves direction and the final image
    /// must return to the start for the first time.
    fn permutation(&mut self, ps: &[Vec<P>], subject: &E) -> Option<bool> {
        // The order of a transposition is determined by its two
        // members. Reuse set matching, including min and max on integers.
        if let [pair] = ps
            && pair.len() == 2
            && let Some(points) = subject.with_resolved(|e| {
                let E::AbstractLiteral(_, A::Permutation(rows)) = e else {
                    return None;
                };
                let mut moved = rows.iter().filter(|row| row.len() > 1);
                let cycle = moved.next()?;
                (cycle.len() == 2 && moved.next().is_none()).then(|| A::Set(cycle.clone()))
            })?
        {
            return self.visit(&P::Compound(A::Set(pair.clone())), &points.into());
        }
        let values = ordered(&subject.domain_of()?.as_permutation()?.1)?;
        let n = ps.iter().map(Vec::len).sum();
        if values.len() < n {
            return Some(false);
        }
        let moves_all = values.len() == n;
        if !moves_all {
            self.tests.push(eq(card(subject), number(n)));
        }
        let mut seen = Vec::<E>::new();
        for cycle in ps {
            if cycle.len() < 2 {
                return Some(false);
            }
            let start = if moves_all && seen.is_empty() {
                E::from(values.first()?.clone())
            } else {
                let counts: Vec<_> = values
                    .iter()
                    .map(|v| {
                        let x = E::from(v.clone());
                        let mut excluded = seen.clone();
                        if !moves_all {
                            excluded.push(image(subject, x.clone()));
                        }
                        let unused = excluded
                            .into_iter()
                            .map(|y| E::Neq(M::new(), Moo::new(x.clone()), Moo::new(y)))
                            .collect();
                        E::ToInt(M::new(), Moo::new(and(unused)))
                    })
                    .collect();
                ranked(&values, &counts, 0, n - seen.len(), true)?
            };
            let mut point = start.clone();
            for (i, p) in cycle.iter().enumerate() {
                if i > 0 {
                    self.tests.push(E::Neq(
                        M::new(),
                        Moo::new(point.clone()),
                        Moo::new(start.clone()),
                    ));
                }
                if !self.visit(p, &point)? {
                    return Some(false);
                }
                seen.push(point.clone());
                point = image(subject, point);
            }
            // A permutation is bijective. After the other cycles have
            // closed, the remaining moved points can only return to
            // this start once we have visited them all.
            if seen.len() < n {
                self.tests.push(eq(point, start));
            }
        }
        Some(true)
    }
}

impl P {
    /// A generator tests the pattern once per element. Straight projections
    /// like (x,_) and Assigned(w) need no element domain. For collections
    /// retain a match until the generator is instantiated, when the axis,
    /// cardinality and order can depend on the particular element.
    pub fn generator(
        self,
        subject: E,
        bindings: Vec<super::DeclarationPtr>,
    ) -> (Option<E>, Vec<(Name, E)>) {
        use uniplate::Uniplate;
        // In an uninstantiated definition, keep the pattern's type
        // information. Printing a bare projection such as t.Assigned can
        // otherwise lose the requirement that t is a variant.
        let unresolved = matches!(self, P::Compound(_)) && subject.depends_on_application();
        if !unresolved
            && self.universe().iter().all(|p| {
                matches!(
                    p,
                    P::Wildcard
                        | P::Bind(_)
                        | P::Literal(_)
                        | P::Compound(A::Tuple(_) | A::Record(_) | A::Variant(_))
                )
            })
        {
            let mut case = Case::default();
            if case.visit(&self, &subject) == Some(true) {
                let guard = (!case.tests.is_empty()).then(|| and(case.tests));
                return (guard, case.bindings);
            }
        }

        let scope = super::SymbolTablePtr::new();
        for ptr in &bindings {
            scope.write().insert(ptr.clone());
        }
        let subject = Moo::new(subject);
        let project = |body| {
            E::Match(
                M::new(),
                subject.clone(),
                vec![Arm {
                    pattern: self.clone(),
                    bare_alternative: false,
                    scope: scope.clone(),
                    guard: None,
                    body,
                }],
            )
        };
        // A Boolean match with no applicable arm is false.
        let guard = project(true.into());
        let values = bindings
            .into_iter()
            .map(|ptr| {
                let name = ptr.name().clone();
                (name, project(super::Reference::new(ptr).into()))
            })
            .collect();
        (Some(guard), values)
    }
}

fn occurs(value: &Literal, collection: &E) -> E {
    E::ToInt(M::new(), Moo::new(member(value.clone().into(), collection)))
}

/// Compile a match into ordinary tests, projections and conditionals.
/// A failed guard moves on to the next arm. Failure of a selected
/// body does not. Even a wildcard requires a defined subject.
pub fn lower(subject: &E, arms: &[Arm]) -> Option<E> {
    let mut cases = Vec::new();
    for arm in arms {
        let mut case = Case::default();
        if !case.visit(&arm.pattern, subject)? {
            continue;
        }
        let (guard, body) = arm.instantiate(case.bindings)?;
        case.tests.extend(guard);
        let test = and(case.tests);
        match eval_constant(&test) {
            Some(Literal::Bool(false)) => continue,
            Some(Literal::Bool(true)) => {
                cases.push((None, body));
                break;
            }
            _ => cases.push((Some(test), body)),
        }
    }
    let mut result = None;
    while let Some((test, body)) = cases.pop() {
        result = Some(match (test, result) {
            (None, _) => body,
            (Some(test), None) => E::Bubble(M::new(), Moo::new(body), Moo::new(test)),
            (Some(test), Some(other)) => conditional(test, body, other),
        });
    }
    let Some(value) = result else {
        return undefined_value(&result_type(arms));
    };
    let mut checks = Vec::new();
    subject.require_value(&mut checks);
    Some(if checks.is_empty() {
        value
    } else {
        E::Bubble(M::new(), Moo::new(value), Moo::new(and(checks)))
    })
}
