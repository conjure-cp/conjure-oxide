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
    let lhs_terms = lhs.unwrap_list_cow().ok_or(RuleNotApplicable)?;
    let rhs_terms = rhs.unwrap_list_cow().ok_or(RuleNotApplicable)?;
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

    let bound = i32::try_from(bound).map_err(|_| RuleNotApplicable)?;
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
