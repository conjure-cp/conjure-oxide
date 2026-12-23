//! Bounds on one use of a sum. Its declaration and other uses are unchanged.

use super::categories::{Category, CategoryOf};
use super::{
    AbstractLiteral, Atom, Expression as E, GroundDomain, Literal, Metadata, Moo, Range, ReturnType,
};
use crate::{into_matrix_expr, matrix_expr};

#[derive(Clone, Copy)]
enum Use {
    Min,
    Geq,
    Lt,
    Gt,
    Leq,
    Eq,
    Neq,
}

impl Use {
    // Equality has to distinguish k from k+1. The cap may be one
    // greater than the largest integer we can write in a model.
    fn cap(self, k: i32) -> i64 {
        i64::from(k) + i64::from(matches!(self, Self::Gt | Self::Leq | Self::Eq | Self::Neq))
    }

    // r measures the distance from the cap. A minimum discards any
    // excess. Equality tests the value just below the cap.
    fn result(self, k: i32, r: E) -> E {
        match self {
            Self::Min => sum(k.into(), clip(r)),
            Self::Geq | Self::Gt => E::Geq(Metadata::new(), Moo::new(r), Moo::new(0.into())),
            Self::Lt | Self::Leq => E::Lt(Metadata::new(), Moo::new(r), Moo::new(0.into())),
            Self::Eq => E::Eq(Metadata::new(), Moo::new(r), Moo::new((-1).into())),
            Self::Neq => E::Neq(Metadata::new(), Moo::new(r), Moo::new((-1).into())),
        }
    }
}

fn clip(n: E) -> E {
    E::Min(Metadata::new(), Moo::new(matrix_expr![0.into(), n]))
}

fn sum(a: E, b: E) -> E {
    E::Sum(Metadata::new(), Moo::new(matrix_expr![a, b]))
}

fn integer(e: &E) -> Option<i32> {
    e.with_resolved(|v| i32::try_from(v).ok())?
}

// Aggregation ignores index labels. Do not look through a domain
// annotation here as that could discard a local constraint.
fn with_items<T>(e: &E, f: impl FnOnce(&[E]) -> Option<T>) -> Option<T> {
    e.with_resolved(|value| match value {
        E::AbstractLiteral(_, AbstractLiteral::Matrix(items, _)) => f(items),
        E::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Matrix(items, _))),
        ) => f(&items.iter().cloned().map(E::from).collect::<Vec<_>>()),
        _ => None,
    })?
}

impl E {
    /// Refine a bounded use of a non-negative sum before inferring a
    /// domain for the full value. Retain ordinary linear constraints
    /// when the backend can already represent the whole sum.
    pub fn saturate_sum(&self) -> Option<Self> {
        self.with_sum(|usage, k, values| with_items(values, |items| bounded_sum(usage, k, items)))
    }

    /// Refine uses of a wide sum while its named operands still
    /// have their original arithmetic meaning.
    pub(crate) fn saturate_sum_uses(&self) -> Option<Self> {
        use uniplate::Uniplate;
        self.any_expression(|e| e.saturate_sum().is_some())
            .then(|| {
                self.transform(&|node| {
                    node.invalidate_cached_content_hash();
                    node.saturate_sum().unwrap_or(node)
                })
            })
    }

    // A where clause can need the same answer before rewriting.
    pub(super) fn constant_sum_use(&self) -> Option<Literal> {
        self.with_sum(|usage, k, values| {
            let n = super::eval::eval_list_items::<i32>(values)?
                .into_iter()
                .map(i128::from)
                .sum::<i128>();
            let r = i32::try_from((n - i128::from(usage.cap(k))).min(0)).ok()?;
            super::eval_constant(&usage.result(k, r.into()))
        })
    }

    fn with_sum<T>(&self, f: fn(Use, i32, &E) -> Option<T>) -> Option<T> {
        let (a, b, left, right) = match self {
            E::Min(_, args) => {
                return with_items(args, |args| {
                    let [a, b] = args else { return None };
                    bounded_pair(a, b, Use::Min, Use::Min, f)
                });
            }
            E::Eq(_, a, b) => (a, b, Use::Eq, Use::Eq),
            E::Neq(_, a, b) => (a, b, Use::Neq, Use::Neq),
            E::Lt(_, a, b) => (a, b, Use::Lt, Use::Gt),
            E::Leq(_, a, b) => (a, b, Use::Leq, Use::Geq),
            E::Gt(_, a, b) => (a, b, Use::Gt, Use::Lt),
            E::Geq(_, a, b) => (a, b, Use::Geq, Use::Leq),
            _ => return None,
        };
        bounded_pair(a, b, left, right, f)
    }
}

fn bounded_pair<T>(
    a: &E,
    b: &E,
    left: Use,
    right: Use,
    f: fn(Use, i32, &E) -> Option<T>,
) -> Option<T> {
    for (source, bound, usage) in [(a, b, left), (b, a, right)] {
        let answer = source.with_resolved(|v| {
            let E::Sum(_, values) = v else { return None };
            let k = integer(bound).or_else(|| {
                if bound.category_of() >= Category::Decision {
                    return None;
                }
                super::eval::unwrap_expr::<i32>(bound)
            })?;
            if k < 0 {
                return None;
            }
            f(usage, k, values)
        })?;
        if answer.is_some() {
            return answer;
        }
    }
    None
}

fn bounds(e: &E) -> Option<(i32, i32)> {
    let d = e.domain_of()?.resolve().ok()?;
    match d.as_ref() {
        GroundDomain::Empty(ReturnType::Int) => Some((0, 0)),
        GroundDomain::Int(ranges, _) => {
            let r = Range::spanning(ranges);
            Some((*r.low()?, *r.high()?))
        }
        _ => None,
    }
}

/// Preserve the guards even when the terms can no longer affect the total.
fn guarded(value: E, terms: &[E]) -> E {
    let mut checks = Vec::new();
    for term in terms {
        term.require_value(&mut checks);
    }
    if checks.is_empty() {
        return value;
    }
    let guard = E::And(Metadata::new(), Moo::new(into_matrix_expr![checks]));
    E::Bubble(Metadata::new(), Moo::new(value), Moo::new(guard))
}

// Recognise a positive weight and a non-negative multiplicity.
fn with_weight<T>(e: &E, f: impl FnOnce(i32, &E, i32, i32) -> Option<T>) -> Option<T> {
    e.with_resolved(|e| {
        let E::Product(_, args) = e else { return None };
        with_items(args, |factors| {
            let [a, b] = factors else { return None };
            let (w, n) = if let Some(w) = integer(a) {
                (w, b)
            } else {
                (integer(b)?, a)
            };
            let (lo, hi) = bounds(n)?;
            if lo < 0 || w <= 0 {
                return None;
            }
            f(w, n, lo, hi)
        })
    })?
}

// Write the cap as w*q+d with 0 < d <= w. For non-negative n,
// min(cap,w*n) = w*min(q,n) + d*toInt(n>q). Each term fits even
// when the product and the cap do not.
fn bounded_weight(e: &E, cap: i64) -> Option<Vec<(E, i32)>> {
    with_weight(e, |w, n, _, hi| {
        if i64::from(w) * i64::from(hi) < cap {
            return None;
        }
        if cap == 0 {
            return Some(Vec::new());
        }
        let q = i32::try_from((cap - 1) / i64::from(w)).ok()?;
        let d = i32::try_from(cap - i64::from(w) * i64::from(q)).ok()?;
        let product =
            |w: i32, x| E::Product(Metadata::new(), Moo::new(matrix_expr![E::from(w), x]));
        if hi == 1 {
            return Some(vec![(product(d, n.clone()), d)]);
        }
        let mut parts = Vec::new();
        if q > 0 {
            let count = E::Min(
                Metadata::new(),
                Moo::new(matrix_expr![E::from(q), n.clone()]),
            );
            parts.push((product(w, count), w.checked_mul(q)?));
        }
        let more = E::Gt(Metadata::new(), Moo::new(n.clone()), Moo::new(q.into()));
        let bit = E::ToInt(Metadata::new(), Moo::new(more));
        // The comparison absorbs undefinedness. Keep it on the product.
        parts.push((guarded(product(d, bit), std::slice::from_ref(n)), d));
        Some(parts)
    })
}

fn bounded_sum(usage: Use, k: i32, terms: &[E]) -> Option<E> {
    let cap = usage.cap(k);
    let mut remaining = cap;
    let mut low = 0_i128;
    let mut high = 0_i128;
    let mut non_negative = true;
    let mut variables = Vec::new();
    for (i, term) in terms.iter().enumerate() {
        let (lo, hi) = if let Some(v) = integer(term) {
            remaining = (remaining - i64::from(v.max(0))).max(0);
            (v, v)
        } else if let Some(range) = bounds(term) {
            variables.push((term, range.1));
            range
        } else if let Some(nested) = term.with_resolved(|v| {
            let E::Sum(_, xs) = v else { return None };
            with_items(xs, |xs| Some(xs.to_vec()))
        })? {
            // Flatten a nested sum only if it needs more range.
            let mut flat = terms.to_vec();
            flat.splice(i..=i, nested);
            return bounded_sum(usage, k, &flat);
        } else {
            let (min, max) = with_weight(term, |w, _, lo, hi| {
                Some((
                    i128::from(w) * i128::from(lo),
                    i128::from(w) * i128::from(hi),
                ))
            })?;
            low += min;
            high += max;
            variables.push((term, i32::try_from(max).unwrap_or(i32::MAX)));
            continue;
        };
        low += i128::from(lo);
        high += i128::from(hi);
        non_negative &= lo >= 0;
    }
    if high <= i128::from(i32::MAX) {
        return None;
    }
    // The lower bound alone can settle this use, including any negative terms.
    if low >= i128::from(cap) {
        return Some(usage.result(k, guarded(0.into(), terms)));
    }
    if !non_negative {
        return None;
    }

    // Start at -cap plus the constant subtotal. Add as many terms as
    // fit before clipping to zero. Adding a non-negative i32 to a
    // non-positive remainder always fits, even for cap = 2^31.
    let start = i32::try_from(-remaining).ok()?;
    let mut chunk = vec![E::from(start)];
    let mut upper = start;
    let terms = variables.into_iter().flat_map(|(term, hi)| {
        bounded_weight(term, remaining).unwrap_or_else(|| vec![(term.clone(), hi)])
    });
    for (x, hi) in terms {
        if let Some(next) = upper.checked_add(hi) {
            upper = next;
        } else {
            let subtotal = E::Sum(Metadata::new(), Moo::new(into_matrix_expr![chunk]));
            chunk = vec![clip(subtotal)];
            upper = hi;
        }
        chunk.push(x);
    }
    let r = E::Sum(Metadata::new(), Moo::new(into_matrix_expr![chunk]));
    Some(usage.result(k, r))
}
