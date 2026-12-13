use conjure_cp::ast::{Expression as Expr, Metadata, Moo, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// `a != b ~~> !(a = b)` for total multisets.
#[register_rule("Minion", 8600, [Neq])]
fn multiset_inequality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Neq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(
        a.try_return_type(),
        Some(conjure_cp::ast::ReturnType::MSet(_))
    ) || !expr.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    let equal = Expr::Eq(Metadata::new(), a.clone(), b.clone());
    Ok(RuleEffect::pure(Expr::Not(
        Metadata::new(),
        Moo::new(equal),
    )))
}
