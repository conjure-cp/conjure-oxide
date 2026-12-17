use crate::backends::counting::matrix_entries;
use conjure_cp::ast::{
    Expression as Expr, Literal, Metadata, Moo, SymbolTable,
    eval::{function_mappings, global_cardinality_values, negative_occurrence_bound},
};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

// Compact breaks ties between rules of equal priority and depth by name.

/// `globalCardinality(xs, function(v1 --> c1, v2 --> c2)) ~~> gcc(xs, [v1,v2], [c1,c2]) /\ sum([c1,c2]) <= |xs|`.
/// Use equality when the distinct values cover every input domain.
#[register_rule("Minion", 4060, [GlobalCardinality])]
fn gcc_to_minion_gcc(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    lower_global_cardinality(expr, Expr::MinionGcc)
}

/// `globalCardinality(xs, function(v1 --> c1, v2 --> c2)) ~~> gccweak(xs, [v1,v2], [c1,c2]) /\ sum([c1,c2]) <= |xs|`.
/// Use equality when the distinct values cover every input domain.
#[register_rule("Minion", 4060, [GlobalCardinality])]
fn gcc_to_minion_gccweak(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    lower_global_cardinality(expr, Expr::MinionGccWeak)
}

/// Each input contributes to at most one distinct count. Keep the implied constraint
/// inside the same Boolean expression so negation and reification apply to it too.
fn lower_global_cardinality(
    expr: &Expr,
    propagator: fn(Metadata, Moo<Expr>, Moo<Expr>, Moo<Expr>) -> Expr,
) -> ApplicationResult {
    let Expr::GlobalCardinality(meta, vars, bounds) = expr else {
        return Err(RuleNotApplicable);
    };
    let inputs = matrix_entries(vars).ok_or(RuleNotApplicable)?;
    if super::matching_too_large(&inputs) {
        return Err(RuleNotApplicable);
    }
    let pairs = function_mappings(bounds).ok_or(RuleNotApplicable)?;
    // Leave invalid counts and repeated keys for the operand checks to diagnose.
    if negative_occurrence_bound(&pairs).is_some() {
        return Err(RuleNotApplicable);
    }
    let listed = global_cardinality_values(&pairs)
        .ok()
        .flatten()
        .ok_or(RuleNotApplicable)?;
    if !listed
        .iter()
        .all(|key| matches!(key.as_ref(), Literal::Int(_)))
    {
        return Err(RuleNotApplicable);
    }
    if pairs.is_empty() {
        return Ok(RuleEffect::pure(true.into()));
    }
    let (values, counts): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
    let size = i32::try_from(inputs.len()).map_err(|_| RuleNotApplicable)?;
    let covered = inputs.iter().all(|input| {
        input
            .domain_of()
            .and_then(|domain| domain.resolve().ok())
            .and_then(|domain| domain.values().ok())
            .is_some_and(|mut domain| domain.all(|v| listed.contains(&v.into())))
    });
    let counts = Moo::new(into_matrix_expr![counts]);
    let gcc = propagator(
        meta.clone(),
        Moo::new(into_matrix_expr![inputs]),
        Moo::new(into_matrix_expr![values]),
        counts.clone(),
    );
    let sum = Moo::new(Expr::Sum(Metadata::new(), counts));
    let compare = if covered { Expr::Eq } else { Expr::Leq };
    let bound = compare(Metadata::new(), sum, Moo::new(size.into()));
    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(into_matrix_expr![vec![gcc, bound]]),
    )))
}
