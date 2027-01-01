use super::super::MSetCounts;
use crate::guard;
use conjure_cp::ast::{Atom, Expression as Expr, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

#[register_rule("ReprGeneral", 9500, [In])]
fn membership_counts_mset(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    guard!(let Expr::In(_, member, value) = expr &&
        let Expr::Atomic(_, Atom::Reference(reference)) = value.as_ref() &&
        let Some(representation) = reference.get_repr_as::<MSetCounts>()
        else { return Err(RuleNotApplicable) });
    Ok(RuleEffect::pure(
        representation.membership_expr((**member).clone()),
    ))
}

/// Count matching occurrences in a counts multiset.
/// `freq(m,x) ~~> sum([toInt(x = value[i]) * count[i] | i : slots])`.
#[register_rule("ReprGeneral", 9500, [Freq])]
fn frequency_counts_mset(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Freq(_, multiset, member) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(_, Atom::Reference(reference)) = multiset.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let representation = reference
        .get_repr_as::<MSetCounts>()
        .ok_or(RuleNotApplicable)?;
    if !member.is_safe_resolving_lettings() {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(
        representation.frequency_expr((**member).clone()),
    ))
}
