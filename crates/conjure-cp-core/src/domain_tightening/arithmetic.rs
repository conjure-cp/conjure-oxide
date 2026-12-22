//! Interval arithmetic over expressions. Missing endpoints and arithmetic overflow
//! lose a bound, never saturate it to a finite value.

use super::{D, Expr, Pass, Range, bounds, integer, support};

/// Reverse the endpoints under negation, dropping any that overflow.
fn neg(a: &Range) -> Range {
    Range::new(
        a.high().and_then(|n| n.checked_neg()),
        a.low().and_then(|n| n.checked_neg()),
    )
}

/// Bound a sum independently at each endpoint.
fn add(a: &Range, b: &Range) -> Range {
    Range::new(
        a.low().zip(b.low()).and_then(|(x, y)| x.checked_add(*y)),
        a.high().zip(b.high()).and_then(|(x, y)| x.checked_add(*y)),
    )
}

/// Bound a product by its four endpoint products, with zero handled exactly.
fn mul(a: &Range, b: &Range) -> Range {
    if matches!(a, Range::Single(0)) || matches!(b, Range::Single(0)) {
        return Range::Single(0);
    }
    let (Some(&l), Some(&h), Some(&x), Some(&y)) = (a.low(), a.high(), b.low(), b.high()) else {
        return Range::Unbounded;
    };
    let values = [
        i64::from(l) * i64::from(x),
        i64::from(l) * i64::from(y),
        i64::from(h) * i64::from(x),
        i64::from(h) * i64::from(y),
    ];
    Range::new(
        values.iter().min().and_then(|n| i32::try_from(*n).ok()),
        values.iter().max().and_then(|n| i32::try_from(*n).ok()),
    )
}

/// Preimage under multiplication by a nonzero constant. Use floor for the upper
/// endpoint and ceiling for the lower, even for negative operands.
fn unscale(a: &Range, k: i32) -> Range {
    let k = i64::from(k);
    let (l, h) = if k < 0 {
        (a.high(), a.low())
    } else {
        (a.low(), a.high())
    };
    let signed = |x: &i32| i64::from(*x) * k.signum();
    let lo = l.and_then(|x| i32::try_from(-(-signed(x)).div_euclid(k.abs())).ok());
    let hi = h.and_then(|x| i32::try_from(signed(x).div_euclid(k.abs())).ok());
    if matches!((lo, hi), (Some(x), Some(y)) if x > y) {
        return Range::Unbounded;
    }
    Range::new(lo, hi)
}

impl Pass {
    /// Infer bounds from operands without expanding collection values.
    pub(super) fn arithmetic(&mut self, expr: &Expr) -> Option<Range> {
        Some(match expr {
            Expr::Neg(_, x) => neg(&self.range(x)),
            Expr::Minus(_, x, y) => add(&self.range(x), &neg(&self.range(y))),
            Expr::Sum(_, xs) if xs.unwrap_list_ref().is_none() => {
                let d = self.domain(xs)?;
                mul(&bounds(support(&d)?.as_ref())?, &d.cardinality_bounds()?)
            }
            Expr::Sum(_, xs) => xs
                .unwrap_list_ref()?
                .iter()
                .fold(Range::Single(0), |r, x| add(&r, &self.range(x))),
            Expr::Product(_, xs) => xs
                .unwrap_list_ref()?
                .iter()
                .fold(Range::Single(1), |r, x| mul(&r, &self.range(x))),
            Expr::Abs(_, x) => {
                let r = self.range(x);
                let hi = r
                    .low()
                    .zip(r.high())
                    .and_then(|(l, h)| Some(l.checked_abs()?.max(h.checked_abs()?)));
                Range::new(Some(0), hi)
            }
            Expr::ToInt(..) => Range::Bounded(0, 1),
            _ => return None,
        })
    }

    /// Push an interval through arithmetic when the inverse is cheap to bound.
    /// Products are inverted only when the remaining factors give a nonzero constant.
    pub(super) fn backward(&mut self, expr: &Expr, bound: &Range) {
        if bound.is_unbounded() {
            return;
        }
        match expr {
            Expr::Neg(_, x) => self.narrow(x, &integer(neg(bound))),
            Expr::Minus(_, x, y) => {
                let left = self.range(x);
                let right = self.range(y);
                self.narrow(x, &integer(add(bound, &right)));
                self.narrow(y, &integer(add(&left, &neg(bound))));
            }
            Expr::Abs(_, x) => {
                let lo = bound.low().copied().unwrap_or(0).max(0);
                let hi = bound.high().copied();
                if hi.is_none_or(|h| h >= lo) {
                    let positive = Range::new(Some(lo), hi);
                    self.narrow(x, &D::Int(vec![neg(&positive), positive], None));
                }
            }
            Expr::Sum(_, xs) | Expr::Product(_, xs) => {
                let Some(items) = xs.unwrap_list_ref() else {
                    return;
                };
                // Prefixes and a running suffix give the bounds of all other terms
                // in linear time, including when the current term is unbounded.
                let product = matches!(expr, Expr::Product(..));
                let combine = if product { mul } else { add };
                let mut suffix = Range::Single(i32::from(product));
                let mut prefix = suffix.clone();
                let mut terms = Vec::with_capacity(items.len());
                for x in items {
                    let term = self.range(x);
                    let next = combine(&prefix, &term);
                    terms.push((x, term, prefix));
                    prefix = next;
                }
                for (x, term, prefix) in terms.into_iter().rev() {
                    let rest = combine(&prefix, &suffix);
                    suffix = combine(&term, &suffix);
                    let inferred = if product {
                        let Range::Single(k) = rest else { continue };
                        if k == 0 {
                            continue;
                        }
                        unscale(bound, k)
                    } else {
                        add(bound, &neg(&rest))
                    };
                    if !inferred.is_unbounded() {
                        self.narrow(x, &integer(inferred));
                    }
                }
            }
            _ => {}
        }
    }
}
