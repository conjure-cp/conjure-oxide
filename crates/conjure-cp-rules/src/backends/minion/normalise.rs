//! Normalising comparisons for Minion.

use conjure_cp::essence_expr;
use conjure_cp::rule_engine::register_rule;
use conjure_cp::{
    ast::{Expression as Expr, Metadata, Moo, SymbolTable},
    into_matrix_expr,
    rule_engine::{ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect},
};

/// Converts Lt to Leq
///
/// Minion only for now, but this could be useful for other solvers too.
///
/// # Rationale
///
/// Minion supports Leq directly in some constraints, such as SumLeq, WeightedSumLeq, ...
/// This transformation makes Lt work with these constraints too without needing special
/// cases in the Minion conversion rules.
#[register_rule("Minion", 8400, [Lt])]
fn lt_to_leq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Lt(_, lhs, rhs) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    // add to rhs so that this is in the correct form for ineq ( x <= y + k)
    // todo (gs248) - tests expect a Sum([rhs, -1]) so we generate that; maybe just use a subtraction instead?
    Ok(RuleEffect::pure(essence_expr!(&lhs <= (&rhs + (-1)))))
}

/// Converts Gt to Geq
///
/// Minion only for now, but this could be useful for other solvers too.
///
/// # Rationale
///
/// Minion supports Geq directly in some constraints, such as SumGeq, WeightedSumGeq, ...
/// This transformation makes Gt work with these constraints too without needing special
/// cases in the Minion conversion rules.
#[register_rule("Minion", 8400, [Gt])]
fn gt_to_geq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Gt(_, lhs, rhs) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(essence_expr!((&lhs + (-1)) >= &rhs)))
}

/// Rewrite `L + a ⋈ R + b` as `L - R ⋈ b - a` so Minion can lower a single weighted sum.
#[register_rule("Minion", 8800, [Eq / Sum, Neq / Sum, Lt / Sum, Leq / Sum, Gt / Sum, Geq / Sum])]
fn sum_comparison_to_constant(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    type Comparison = fn(Metadata, Moo<Expr>, Moo<Expr>) -> Expr;
    let (lhs, rhs, comparison): (_, _, Comparison) = match expr {
        Expr::Eq(_, lhs, rhs) => (lhs, rhs, Expr::Eq),
        Expr::Neq(_, lhs, rhs) => (lhs, rhs, Expr::Neq),
        Expr::Lt(_, lhs, rhs) => (lhs, rhs, Expr::Lt),
        Expr::Leq(_, lhs, rhs) => (lhs, rhs, Expr::Leq),
        Expr::Gt(_, lhs, rhs) => (lhs, rhs, Expr::Gt),
        Expr::Geq(_, lhs, rhs) => (lhs, rhs, Expr::Geq),
        _ => return Err(RuleNotApplicable),
    };
    let (Expr::Sum(_, lhs), Expr::Sum(_, rhs)) = (lhs.as_ref(), rhs.as_ref()) else {
        return Err(RuleNotApplicable);
    };
    // Sum ignores the labels. A bounded matrix may reach this rule before matrix_to_list.
    fn summands(matrix: &Expr) -> Option<std::borrow::Cow<'_, [Expr]>> {
        matrix
            .unwrap_matrix_unchecked_ref()
            .map(|(terms, _)| std::borrow::Cow::Borrowed(terms))
            .or_else(|| matrix.unwrap_list_cow())
    }
    let lhs_terms = summands(lhs).ok_or(RuleNotApplicable)?;
    let rhs_terms = summands(rhs).ok_or(RuleNotApplicable)?;
    let mut bound = 0_i64;
    let mut terms = Vec::with_capacity(lhs_terms.len() + rhs_terms.len());
    for (on_right, summands) in [(false, lhs_terms), (true, rhs_terms)] {
        for term in summands.iter() {
            // Expansion can contribute several summands. In particular, negating an
            // unexpanded comprehension would negate the whole matrix.
            if matches!(term, Expr::Comprehension(..)) {
                return Err(RuleNotApplicable);
            }
            if let Ok(value) = i32::try_from(term) {
                let value = i64::from(value);
                bound = bound
                    .checked_add(if on_right { value } else { -value })
                    .ok_or(RuleNotApplicable)?;
            } else if on_right {
                terms.push(Expr::Neg(Metadata::new(), Moo::new(term.clone())));
            } else {
                terms.push(term.clone());
            }
        }
    }

    let Ok(bound) = i32::try_from(bound) else {
        // The offset can exceed i32 even when both original sums fit.
        // Fold only if the remaining sum is defined and provably on one side.
        let (low, high) = sum_bounds(&terms).ok_or(RuleNotApplicable)?;
        let less = if high < bound {
            true
        } else if low > bound {
            false
        } else {
            return Err(RuleNotApplicable);
        };
        let result = match expr {
            Expr::Eq(..) => false,
            Expr::Neq(..) => true,
            Expr::Lt(..) | Expr::Leq(..) => less,
            Expr::Gt(..) | Expr::Geq(..) => !less,
            _ => return Err(RuleNotApplicable),
        };
        return Ok(RuleEffect::pure(result.into()));
    };
    // Minion lowers strict less-than by subtracting one from the right-hand side.
    if matches!(expr, Expr::Lt(..)) && bound == i32::MIN {
        return Err(RuleNotApplicable);
    }
    let sum = if terms.is_empty() {
        Expr::from(0)
    } else {
        Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr!(terms)))
    };
    Ok(RuleEffect::pure(comparison(
        Metadata::new(),
        Moo::new(sum),
        Moo::new(Expr::from(bound)),
    )))
}

/// Accumulate finite bounds in a wider type without dropping a definedness condition.
fn sum_bounds(terms: &[Expr]) -> Option<(i64, i64)> {
    use conjure_cp::ast::{GroundDomain, Range};
    terms.iter().try_fold((0_i64, 0_i64), |(low, high), term| {
        if !term.is_safe_resolving_lettings() {
            return None;
        }
        let domain = term.domain_of()?.resolve().ok()?;
        let GroundDomain::Int(ranges, _) = domain.as_ref() else {
            return None;
        };
        if !ranges.iter().all(Range::is_finite) {
            return None;
        }
        Some((
            low.checked_add(i64::from(*Range::low_of(ranges)?))?,
            high.checked_add(i64::from(*Range::high_of(ranges)?))?,
        ))
    })
}
