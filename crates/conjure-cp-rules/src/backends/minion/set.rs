use crate::shared::utils::defer_aux_var;
use conjure_cp::ast::Metadata;
use conjure_cp::rule_engine::RuleEffect;

use conjure_cp::ast::AbstractLiteral;
use conjure_cp::ast::Atom;
use conjure_cp::ast::Expression as Expr;
use conjure_cp::ast::Literal;

use conjure_cp::ast::SymbolTable;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, register_rule,
};

/// `x in {1,2} ~~> w-inset(x,[1,2])` for a literal integer set.
/// Name a computed member once its definedness condition has bubbled out.
#[register_rule("Minion", 1, [In])]
fn in_set(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, set) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(values)))) =
        set.as_ref()
    else {
        return Err(RuleNotApplicable);
    };
    let literals = values
        .iter()
        .map(i32::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| RuleNotApplicable)?;

    if let Expr::Atomic(_, atom) = member.as_ref() {
        return Ok(RuleEffect::pure(Expr::MinionWInSet(
            Metadata::new(),
            atom.clone(),
            literals,
        )));
    }

    defer_aux_var(member, move |aux| {
        RuleEffect::new(
            Expr::MinionWInSet(Metadata::new(), aux.as_atom(), literals.clone()),
            vec![aux.top_level_expr()],
            aux.symbols(),
        )
    })
    .ok_or(RuleNotApplicable)
}
