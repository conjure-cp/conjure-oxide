//! Propagate necessary conditions into declaration domains before representation selection.
//!
//! Only asserted conjuncts give unconditional bounds. Keeping the constraints
//! preserves correlations and avoids enumerating values for predicates such as
//! parity over a large interval.

mod arithmetic;
pub mod candidates;
pub(crate) mod finite;
pub(crate) mod generators;
mod matrix;
mod narrow;

use crate::ast::{
    Atom, Expression as Expr, GroundDomain as D, JectivityAttr, Literal, Model, Moo, Range,
    SetAttr,
    comprehension::{Comprehension, ComprehensionQualifier},
    eval_constant,
    serde::{HasId, ObjId},
};
use crate::collections::{HashMap, HashSet, IndexSet};
use narrow::{limit, limit_size, literal_domain, restrict, restrict_support, support};
use std::collections::VecDeque;

/// Tighten decision domains after parameter instantiation and before rewriting.
///
/// For example, `x subsetEq {1, 3, 4}` and `|x| > 0` narrow `set of int` to
/// `set (minSize 1, maxSize 3) of int(1, 3..4)`. Original constraints remain
/// in place even when a bound is exact.
///
/// Stop when no declaration changes or the work budget is exhausted. Missing
/// bounds, unsupported expressions and early termination only limit pruning.
pub fn tighten_domains_from_constraints(model: &mut Model) {
    tighten(model, None);
}

/// Establish finite bounds for a nested search. Its constraints cannot
/// restrict captured decisions, or change already finite solution fields.
pub fn bound_module_decisions(model: &mut Model) -> Result<(), crate::rule_engine::RewriteError> {
    let unbounded: HashSet<_> = model
        .symbols()
        .iter_local()
        .filter_map(|(_, d)| {
            let var = d.as_find()?;
            (!var.domain.has_finite_bounds()).then(|| d.id())
        })
        .collect();
    if !unbounded.is_empty() {
        tighten(model, Some(unbounded));
    }
    finite::check_module_domains(model)
}

fn tighten(model: &mut Model, writable: Option<HashSet<ObjId>>) {
    let mut constraints = Vec::new();
    for expr in model.constraints() {
        conjuncts(expr, &mut constraints);
    }
    let n = constraints.len();
    let mut pass = Pass {
        writable,
        fixed_universes: fixed_universes(model),
        pending: (0..n).collect(),
        queued: vec![true; n],
        ..Default::default()
    };
    // A cycle such as x < y, y <= x can otherwise shave a single value per round.
    for _ in 0..n.saturating_mul(16) {
        let Some(i) = pass.pending.pop_front() else {
            break;
        };
        pass.queued[i] = false;
        pass.current = i;
        pass.propagate(constraints[i]);
    }
    if pass.writable.is_none() {
        matrix::tighten(&constraints);
    }
    for (_, decl) in model.symbols().iter_local() {
        if pass.may_narrow(&decl.id()) {
            narrow::compact_empty_collection(decl);
        }
    }
    if pass.contradiction {
        model.add_constraint(Expr::from(false));
    }
}

/// A later rule may lift total(f), surjective(f) or reflexive(r) into the
/// declaration. Even inside a conditional these predicates quantify over the
/// original universe. Restricting it first would change their truth value.
fn fixed_universes(model: &Model) -> HashSet<ObjId> {
    let mut fixed = HashSet::default();
    let mut inspect = |node: &Expr| {
        if let Expr::AttributeAsConstraint(_, target, name, None, _) = node
            && name.as_str() != "injective"
        {
            target.any_instantiated_expression(|term| {
                if let Expr::Atomic(_, Atom::Reference(r)) = term
                    && let Ok(resolved) = r.resolve()
                {
                    fixed.insert(resolved.into_target().id());
                }
                false
            });
        }
        false
    };
    model.root().any_instantiated_expression(&mut inspect);
    if let Some(objective) = &model.objective {
        objective
            .expression
            .any_instantiated_expression(&mut inspect);
    }
    for (_, decl) in model.symbols().iter_local() {
        if let Some(body) = decl.as_value_letting() {
            body.any_instantiated_expression(&mut inspect);
        }
    }
    fixed
}

/// Flatten asserted conjunctions, retaining a universal quantifier as one constraint.
fn conjuncts<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    if let Expr::And(_, items) = expr {
        if let Some(children) = items.unwrap_list_ref() {
            for child in children {
                conjuncts(child, out);
            }
        } else if matches!(items.as_ref(), Expr::Comprehension(..)) {
            out.push(items);
        }
    } else {
        out.push(expr);
    }
}

/// Work queue and dependencies for one invocation of domain tightening.
#[derive(Default)]
struct Pass {
    /// Indices into the list of asserted conjuncts, each queued at most once.
    pending: VecDeque<usize>,
    /// Membership of the queue, indexed by constraint.
    queued: Vec<bool>,
    /// The constraint whose dependencies are currently being recorded.
    current: usize,
    /// An asserted membership or positive size requires a nonempty element domain.
    contradiction: bool,
    /// Constraints that read each declaration, including through aliases.
    readers: HashMap<ObjId, IndexSet<usize>>,
    /// Declarations whose attributes depend on the original universe.
    fixed_universes: HashSet<ObjId>,
    writable: Option<HashSet<ObjId>>,
    /// Shared domains of literal parameters, which can contain many ranges.
    constants: HashMap<ObjId, Moo<D>>,
    /// Inside a collection quantifier only the bound element may be narrowed.
    element: Option<(ObjId, Moo<D>)>,
    /// A domain generator can narrow `m[i]` only if `i` ranges over the whole axis.
    axis: Option<(ObjId, Moo<D>)>,
}

/// A single interval without a representation preference.
fn integer(range: Range) -> D {
    D::Int(vec![range], None)
}

/// Enclose the integer domain in one interval for arithmetic or ordering.
fn bounds(d: &D) -> Option<Range> {
    match d {
        D::Int(xs, _) if !xs.is_empty() => Some(Range::spanning(xs)),
        _ => None,
    }
}

impl Pass {
    fn may_narrow(&self, id: &ObjId) -> bool {
        !self.fixed_universes.contains(id)
            && self.writable.as_ref().is_none_or(|set| set.contains(id))
    }

    /// Send necessary conditions from one asserted predicate to its operands.
    fn propagate(&mut self, expr: &Expr) {
        match expr {
            Expr::LettingApplication(..) | Expr::Atomic(_, Atom::Reference(_)) => {
                expr.with_resolved(|expanded| {
                    if matches!(expanded, Expr::Atomic(..)) {
                        return;
                    }
                    let mut parts = Vec::new();
                    conjuncts(expanded, &mut parts);
                    for part in parts {
                        self.propagate(part);
                    }
                });
            }
            Expr::Eq(_, x, y) => {
                let left = self.domain(x);
                let right = self.domain(y);
                if let Some(d) = right {
                    self.narrow(x, &d);
                }
                if let Some(d) = left {
                    self.narrow(y, &d);
                }
            }
            Expr::Neq(_, x, y) => {
                self.exclude(x, y);
                self.exclude(y, x);
            }
            Expr::Geq(_, x, y) | Expr::Gt(_, x, y) => {
                self.ordered(y, x, matches!(expr, Expr::Gt(..)))
            }
            Expr::Leq(_, x, y) | Expr::Lt(_, x, y) => {
                self.ordered(x, y, matches!(expr, Expr::Lt(..)))
            }
            Expr::AttributeAsConstraint(_, x, name, Some(n), _) => {
                if let Range::Single(k) = self.range(n) {
                    match name.as_str() {
                        "size" => self.size(x, &Range::Single(k)),
                        "minSize" => self.size(x, &Range::UnboundedR(k)),
                        "maxSize" => self.size(x, &Range::UnboundedL(k)),
                        _ => {}
                    }
                }
            }
            Expr::InDomain(_, x, dom) => {
                if let Ok(d) = dom.resolve() {
                    self.narrow(x, &d);
                }
            }
            Expr::In(_, x, y) => {
                if let Some(collection) = self.domain(y)
                    && let Some(inner) = support(&collection)
                {
                    // A universal body can be vacuously true on an empty source.
                    if self.element.is_none()
                        && self.axis.is_none()
                        && matches!(inner.as_ref(), D::Empty(_))
                    {
                        self.contradiction = true;
                    }
                    self.narrow(x, &inner);
                    self.size(y, &Range::UnboundedR(1));
                }
            }
            Expr::SubsetEq(_, x, y)
            | Expr::Subset(_, x, y)
            | Expr::Subsequence(_, x, y)
            | Expr::Substring(_, x, y) => self.subset(x, y, matches!(expr, Expr::Subset(..))),
            Expr::SupsetEq(_, x, y) | Expr::Supset(_, x, y) => {
                self.subset(y, x, matches!(expr, Expr::Supset(..)))
            }
            Expr::Comprehension(_, c) if self.element.is_none() && self.axis.is_none() => {
                self.universal(c)
            }
            Expr::Or(_, items) => {
                if let Some(items) = items.unwrap_list_ref() {
                    self.alternatives(items);
                }
            }
            _ => {}
        }
    }

    /// An OR can constrain a variable only when every alternative does so.
    /// Union the ranges of equalities on a common variable, keeping holes.
    fn alternatives(&mut self, items: &[Expr]) {
        let Some(Expr::Eq(_, first, _)) = items.first() else {
            return;
        };
        let Expr::Atomic(_, Atom::Reference(subject)) = first.as_ref() else {
            return;
        };
        let mut ranges = Vec::new();
        for item in items {
            let Expr::Eq(_, lhs, rhs) = item else { return };
            if !matches!(lhs.as_ref(), Expr::Atomic(_, Atom::Reference(r)) if r.id() == subject.id())
            {
                return;
            }
            let Some(d) = self.domain(rhs) else { return };
            let D::Int(term, _) = d.as_ref() else {
                return;
            };
            ranges.extend_from_slice(term);
        }
        self.narrow(first, &D::Int(Range::normalise(&ranges), None));
    }

    /// Restrict a collection element or a whole matrix axis symbolically.
    /// Filtered generators and nested quantifiers can have vacuous bodies.
    fn universal(&mut self, c: &Comprehension) {
        // A filter, additional generator or implication may make the body vacuous.
        let mut body = Vec::new();
        conjuncts(&c.return_expression, &mut body);
        match c.qualifiers.as_slice() {
            [ComprehensionQualifier::Generator { ptr }] => {
                let Some(axis) = ptr.domain().and_then(|d| d.resolve().ok()) else {
                    return;
                };
                self.axis = Some((ptr.id(), axis));
                for child in body {
                    self.propagate(child);
                }
                self.axis = None;
            }
            [ComprehensionQualifier::ExpressionGenerator { ptr }] => {
                let Some(source) = ptr.as_quantified_expr() else {
                    return;
                };
                let Some(mut collection) = self.domain(&source) else {
                    return;
                };
                // A sequence generator yields (position,value) pairs. Compute positions
                // without counting (potentially combinatorial) values in the alphabet.
                let inner = match collection.as_ref() {
                    D::Sequence(attr, values) => Moo::new(D::Tuple(
                        vec![Moo::new(integer(attr.position_range(None))), values.clone()],
                        None,
                    )),
                    _ => {
                        let Some(inner) = collection.element_domain() else {
                            return;
                        };
                        inner
                    }
                };
                self.element = Some((ptr.id(), inner));
                for child in body {
                    self.propagate(child);
                }
                if let Some((_, d)) = self.element.take() {
                    narrow::restrict_elements(&mut collection, &d);
                    self.narrow(&source, &collection);
                }
            }
            _ => {}
        }
    }

    /// Propagate `x <= y` or `x < y` in both directions when endpoints exist.
    fn ordered(&mut self, x: &Expr, y: &Expr, strict: bool) {
        let offset = i32::from(strict);
        if let Some(hi) = self.range(y).high().and_then(|n| n.checked_sub(offset)) {
            self.narrow(x, &integer(Range::UnboundedL(hi)));
        }
        if let Some(lo) = self.range(x).low().and_then(|n| n.checked_add(offset)) {
            self.narrow(y, &integer(Range::UnboundedR(lo)));
        }
    }

    /// Split an integer domain around the single forbidden value of `y`.
    fn exclude(&mut self, x: &Expr, y: &Expr) {
        let Range::Single(n) = self.range(y) else {
            return;
        };
        let (Some(lo), Some(hi)) = (n.checked_sub(1), n.checked_add(1)) else {
            return;
        };
        self.narrow(
            x,
            &D::Int(vec![Range::UnboundedL(lo), Range::UnboundedR(hi)], None),
        );
    }

    /// Propagate element support towards the subset and size bounds both ways.
    fn subset(&mut self, x: &Expr, y: &Expr, strict: bool) {
        let (Some(mut left), Some(right)) = (self.domain(x), self.domain(y)) else {
            return;
        };
        if let Some(inner) = support(&right) {
            restrict_support(&mut left, &inner);
            self.narrow(x, &left);
        }
        let offset = i32::from(strict);
        if let Some(max) = right
            .cardinality_bounds()
            .and_then(|r| r.high().copied())
            .and_then(|n| n.checked_sub(offset))
        {
            self.size(x, &Range::UnboundedL(max));
        }
        if let Some(min) = left
            .cardinality_bounds()
            .and_then(|r| r.low().copied())
            .and_then(|n| n.checked_add(offset))
        {
            self.size(y, &Range::UnboundedR(min));
        }
    }

    /// Intersect the cardinality of a collection or the number of partition parts.
    fn size(&mut self, expr: &Expr, bound: &Range) {
        if let Expr::Parts(_, p) = expr {
            if let Some(mut domain) = self.domain(p)
                && let D::Partition(attr, _) = &mut *domain
            {
                limit(&mut attr.num_parts, bound);
                self.narrow(p, &domain);
            }
        } else if let Some(mut domain) = self.domain(expr) {
            // Carry a forced zero through to the declaration even if an earlier
            // constraint already required an element. Only a find can turn that
            // conflict into an unconditional contradiction.
            if bound.high().is_some_and(|&n| n <= 0)
                && let Some(size) = narrow::size_mut(&mut domain)
            {
                *size = Range::Single(0);
            } else {
                limit_size(&mut domain, bound);
            }
            self.narrow(expr, &domain);
        }
    }

    /// Use an unbounded interval when an operand has no known integer bounds.
    fn range(&mut self, expr: &Expr) -> Range {
        self.domain(expr)
            .as_deref()
            .and_then(bounds)
            .unwrap_or(Range::Unbounded)
    }

    /// Read current declarations and record dependencies. Avoid general constant
    /// folding or `domain_of` on comprehensions, which can expand large generators.
    fn domain(&mut self, expr: &Expr) -> Option<Moo<D>> {
        match expr {
            Expr::LettingApplication(_, call) => self.domain(&call.expand_value()),
            Expr::Atomic(_, Atom::Reference(r)) => {
                let target = r.resolve().ok()?.into_target();
                if let Some((id, axis)) = &self.axis
                    && *id == target.id()
                {
                    return Some(axis.clone());
                }
                if let Some((id, domain)) = &self.element
                    && *id == target.id()
                {
                    return Some(domain.clone());
                }
                if let Some(var) = target.ptr().as_find() {
                    self.readers
                        .entry(target.id())
                        .or_default()
                        .insert(self.current);
                    return var.domain.resolve().ok();
                }
                if let Some(domain) = self.constants.get(&target.id()) {
                    return Some(domain.clone());
                }
                target
                    .with_one_binding(|body| {
                        let domain = self.domain(body)?;
                        if matches!(
                            body,
                            Expr::Atomic(_, Atom::Literal(_)) | Expr::AbstractLiteral(..)
                        ) {
                            self.constants.insert(target.id(), domain.clone());
                        }
                        Some(domain)
                    })
                    .flatten()
            }
            Expr::Atomic(_, Atom::Literal(l)) => literal_domain(l).map(Moo::new),
            Expr::AbstractLiteral(..) if plain_literal(expr) => {
                literal_domain(&eval_constant(expr)?).map(Moo::new)
            }
            Expr::TypeAnnotation(_, x, _) | Expr::DomainAnnotation(_, x, _) => self.domain(x),
            Expr::Parts(_, p) => crate::ast::Domain::Ground(self.domain(p)?)
                .parts_domain()?
                .resolve()
                .ok(),
            Expr::Card(_, x) => Some(Moo::new(integer(self.domain(x)?.cardinality_bounds()?))),
            Expr::Defined(_, x) | Expr::Range(_, x) => {
                let mapping = self.domain(x)?;
                let size = mapping.cardinality_bounds()?;
                let keys = matches!(expr, Expr::Defined(..));
                let (inner, jectivity) = match mapping.as_ref() {
                    D::Function(a, from, to) => {
                        (if keys { from.clone() } else { to.clone() }, &a.jectivity)
                    }
                    D::Sequence(a, to) => (
                        if keys {
                            Moo::new(integer(a.position_range(None)))
                        } else {
                            to.clone()
                        },
                        &a.jectivity,
                    ),
                    _ => return None,
                };
                let size = if keys
                    || matches!(
                        jectivity,
                        JectivityAttr::Injective | JectivityAttr::Bijective
                    ) {
                    size
                } else {
                    Range::new(None, size.high().copied())
                };
                Some(Moo::new(D::Set(SetAttr::new(size), inner)))
            }
            Expr::RecordField(_, x, name) => match self.domain(x)?.as_ref() {
                D::Record(fields, _) | D::Variant(fields, _) => fields
                    .iter()
                    .find(|f| f.name == *name)
                    .map(|f| f.value.clone()),
                _ => None,
            },
            Expr::UnsafeIndex(_, x, indices) => match self.domain(x)?.as_ref() {
                D::Matrix(inner, axes, _) if axes.len() == indices.len() => Some(inner.clone()),
                D::Tuple(fields, _) => fields.get(tuple_index(indices)?).cloned(),
                _ => None,
            },
            Expr::Min(_, xs) | Expr::Max(_, xs) => {
                let d = self.domain(xs)?;
                support(&d)
            }
            Expr::Image(_, x, _) => match self.domain(x)?.as_ref() {
                D::Function(_, _, inner) | D::Sequence(_, inner) => Some(inner.clone()),
                _ => None,
            },
            _ => self.arithmetic(expr).map(integer).map(Moo::new),
        }
    }

    /// Propagate a restriction back through projections and aliases to a find.
    /// Only an actual change to a declaration schedules its readers again.
    fn narrow(&mut self, expr: &Expr, hint: &D) {
        match expr {
            Expr::LettingApplication(_, call) => self.narrow(&call.expand_value(), hint),
            Expr::Atomic(_, Atom::Reference(r)) => {
                let Ok(resolved) = r.resolve() else { return };
                let target = resolved.into_target();
                if let Some((id, d)) = &mut self.element {
                    if *id == target.id() {
                        restrict(d, hint);
                    }
                    return;
                }
                if self.axis.is_some() || self.fixed_universes.contains(&target.id()) {
                    return;
                }
                let mut decl = target.ptr().clone();
                let Some(var) = decl.as_find() else {
                    // A named expression may itself be an arithmetic expression or projection.
                    target.with_alias_body(|body| self.narrow(body, hint));
                    return;
                };
                if !self.may_narrow(&target.id()) {
                    return;
                }
                let Ok(current) = var.domain.resolve() else {
                    return;
                };
                if current.as_ref() == hint || var.element_domains.is_some() {
                    return;
                }
                let mut new = current.as_ref().clone();
                restrict(&mut new, hint);
                // A nonempty collection over an empty alphabet cannot be represented
                // by all backends. Use the empty collection as a placeholder and
                // make any conflicting minimum explicit. Only do this for an actual
                // find: an empty domain nested under an optional value is harmless.
                let no_elements = matches!(&new,
                    D::Set(_, inner) | D::MSet(_, inner) | D::Sequence(_, inner)
                    if matches!(inner.as_ref(), D::Int(ranges, _) if ranges.is_empty()));
                if (no_elements || hint.sole_empty_collection().is_some())
                    && let Some(size) = narrow::size_mut(&mut new)
                {
                    self.contradiction |= !size.contains(&0);
                    *size = Range::Single(0);
                }
                if new == *current {
                    return;
                }
                drop(var);
                if let Some(mut var) = decl.as_find_mut() {
                    var.domain = new.into();
                }
                if let Some(readers) = self.readers.get(&target.id()) {
                    for &i in readers {
                        if !self.queued[i] {
                            self.queued[i] = true;
                            self.pending.push_back(i);
                        }
                    }
                }
            }
            Expr::TypeAnnotation(_, x, _) | Expr::DomainAnnotation(_, x, _) => self.narrow(x, hint),
            Expr::Card(_, x) => {
                if let Some(bound) = bounds(hint) {
                    self.size(x, &bound);
                }
            }
            Expr::Defined(_, x) | Expr::Range(_, x) => {
                let D::Set(attr, inner) = hint else { return };
                // Even a non-injective mapping cannot have entries without images.
                if attr.size.high() == Some(&0) {
                    self.size(x, &attr.size);
                } else if let Some(mut mapping) = self.domain(x) {
                    narrow::restrict_mapping(
                        &mut mapping,
                        matches!(expr, Expr::Defined(..)),
                        inner,
                        &attr.size,
                    );
                    self.narrow(x, &mapping);
                }
            }
            Expr::Min(_, xs) | Expr::Max(_, xs) => {
                // A lower bound on the minimum (upper bound on the maximum)
                // holds for every element. The converse would be existential.
                let Some(r) = bounds(hint) else { return };
                let bound = if matches!(expr, Expr::Min(..)) {
                    Range::new(r.low().copied(), None)
                } else {
                    Range::new(None, r.high().copied())
                };
                if !bound.is_unbounded()
                    && let Some(mut d) = self.domain(xs)
                {
                    restrict_support(&mut d, &integer(bound));
                    self.narrow(xs, &d);
                }
            }
            Expr::RecordField(_, x, name) => {
                let Some(mut record) = self.domain(x) else {
                    return;
                };
                if let D::Record(fields, _) | D::Variant(fields, _) = &mut *record
                    && let Some(f) = fields.iter_mut().find(|f| f.name == *name)
                {
                    restrict(Moo::make_mut(&mut f.value), hint);
                    self.narrow(x, &record);
                }
            }
            Expr::UnsafeIndex(_, x, indices) => {
                let Some(mut tuple) = self.domain(x) else {
                    return;
                };
                if let D::Matrix(inner, axes, _) = &mut *tuple
                    && let Some((id, axis)) = &self.axis
                    && matches!(indices.as_slice(), [Expr::Atomic(_, Atom::Reference(r))] if r.id() == *id)
                    && axes.as_slice() == std::slice::from_ref(axis)
                {
                    restrict(Moo::make_mut(inner), hint);
                    let saved = self.axis.take();
                    self.narrow(x, &tuple);
                    self.axis = saved;
                } else if let D::Tuple(fields, _) = &mut *tuple
                    && let Some(field) = tuple_index(indices).and_then(|i| fields.get_mut(i))
                {
                    restrict(Moo::make_mut(field), hint);
                    self.narrow(x, &tuple);
                }
            }
            _ => {
                if let Some(bound) = bounds(hint) {
                    self.backward(expr, &bound);
                }
            }
        }
    }
}

/// Recognise literals that can be evaluated without expanding a generator.
fn plain_literal(expr: &Expr) -> bool {
    !expr.any_expression(|node| match node {
        Expr::Atomic(_, Atom::Reference(r)) => {
            !matches!(r.resolve_atomic(), Some(Atom::Literal(_)))
        }
        Expr::AbstractLiteral(..)
        | Expr::Atomic(_, Atom::Literal(_))
        | Expr::Neg(..)
        | Expr::TypeAnnotation(..)
        | Expr::DomainAnnotation(..) => false,
        _ => true,
    })
}

/// Convert a constant one-based Essence tuple index to a field offset.
fn tuple_index(indices: &[Expr]) -> Option<usize> {
    let [Expr::Atomic(_, Atom::Literal(Literal::Int(n)))] = indices else {
        return None;
    };
    usize::try_from(*n).ok()?.checked_sub(1)
}
