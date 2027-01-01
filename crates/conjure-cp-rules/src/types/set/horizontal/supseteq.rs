use conjure_cp::ast::Metadata;
use conjure_cp::ast::{Expression as Expr, SymbolTable};
use conjure_cp::rule_engine::RuleEffect;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, register_rule,
};

/// Reverse the operands to use the corresponding subset rule.
#[register_rule("Base", 8700, [SupsetEq])]
fn supset_eq_to_subset_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    match expr {
        Expr::SupsetEq(_, a, b) => Ok(RuleEffect::pure(Expr::SubsetEq(
            Metadata::new(),
            b.clone(),
            a.clone(),
        ))),
        _ => Err(RuleNotApplicable),
    }
}
