//! The values a decision or generator can take before its exact bounds are known.

use crate::{
    ast::{
        Domain, DomainPtr, Expression as Expr, IntVal, Literal, Metadata, Moo, Range,
        eval_constant, serde::ObjId,
    },
    bug,
    collections::HashMap,
    into_matrix_expr, matrix_expr,
};

/// Cache bounds by declaration, so two generators with the same name can
/// refer to different scopes. Use a fresh cache after changing declarations.
#[derive(Default)]
pub struct IntegerBounds {
    bounds: HashMap<ObjId, Option<Range>>,
}

impl IntegerBounds {
    /// Enclose each range separately. The membership test on the original
    /// domain enforces holes and any dependencies between endpoints.
    pub fn candidates(&mut self, domain: &Domain) -> Option<DomainPtr> {
        let mut ranges = Vec::new();
        for range in domain.as_int()? {
            let candidate = self.range(&range)?;
            if !candidate.is_empty() {
                ranges.push(candidate);
            }
        }
        Some(Domain::int_ground(ranges))
    }

    pub(super) fn range(&mut self, range: &Range<IntVal>) -> Option<Range> {
        match range {
            Range::Single(value) => self.value(value),
            Range::Bounded(lo, hi) => {
                let lo = self.value(lo)?;
                let hi = self.value(hi)?;
                // An endpoint with no defined values makes this whole
                // range empty, even when another range contributes values.
                if lo.is_empty() || hi.is_empty() {
                    return Some(Range::Bounded(1, 0));
                }
                Some(Range::Bounded(*lo.low()?, *hi.high()?))
            }
            _ => None,
        }
    }

    fn bounds(&mut self, domain: &Domain) -> Option<Range> {
        if domain.as_dom_empty().is_some() {
            return Some(Range::Bounded(1, 0));
        }
        let candidate = self.candidates(domain)?;
        let domain = candidate.as_ground()?;
        match domain {
            crate::ast::GroundDomain::Int(ranges, _) if ranges.is_empty() => {
                Some(Range::Bounded(1, 0))
            }
            _ => super::bounds(domain),
        }
    }

    fn expression(&mut self, e: &Expr) -> Option<Range> {
        let e = crate::objective::expand_value_lettings(e);
        if let Some(Literal::Int(n)) = eval_constant(&e) {
            return Some(Range::Single(n));
        }
        self.bounds(e.domain_of_uncached()?.as_ref())
    }

    pub(super) fn value(&mut self, value: &IntVal) -> Option<Range> {
        if let Ok(n) = value.resolve() {
            return Some(Range::Single(n));
        }
        match value {
            IntVal::Const(_) => None,
            IntVal::Reference(r) => {
                if let Some(bound) = self.bounds.get(&r.id()) {
                    return bound.clone();
                }
                // Break cycles through symbolic domains.
                self.bounds.insert(r.id(), None);
                let bound = r
                    .with_alias_body(|e| self.expression(e))
                    .unwrap_or_else(|| self.bounds(r.domain()?.as_ref()));
                self.bounds.insert(r.id(), bound.clone());
                bound
            }
            IntVal::Expr(e) => self.expression(e),
        }
    }
}

/// `x in int(1..k, 7) ~~> (x >= 1 /\ x <= k) \/ x = 7`.
/// Use the same test for a find or generator widened to a finite superset. An unbounded
/// range requires only definedness, even when x is a partial expression.
pub fn integer_membership(value: Moo<Expr>, ranges: Vec<Range<IntVal>>) -> Expr {
    let bound =
        |v| Moo::new(Expr::try_from(v).unwrap_or_else(|e| bug!("invalid integer bound: {e}")));
    let lower = |v| Expr::Geq(Metadata::new(), value.clone(), bound(v));
    let upper = |v| Expr::Leq(Metadata::new(), value.clone(), bound(v));
    let mut alternatives = ranges
        .into_iter()
        .map(|range| match range {
            Range::Single(n) => Expr::Eq(Metadata::new(), value.clone(), bound(n)),
            Range::Bounded(lo, hi) => Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![lower(lo), upper(hi)]),
            ),
            Range::UnboundedR(lo) => lower(lo),
            Range::UnboundedL(hi) => upper(hi),
            Range::Unbounded => Expr::Eq(Metadata::new(), value.clone(), value.clone()),
        })
        .collect::<Vec<_>>();
    match alternatives.len() {
        0 => false.into(),
        1 => alternatives.remove(0),
        _ => Expr::Or(Metadata::new(), Moo::new(into_matrix_expr!(alternatives))),
    }
}
