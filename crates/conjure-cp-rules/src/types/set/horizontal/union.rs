use conjure_cp::ast::ac_operators::ACOperatorKind;
use conjure_cp::ast::comprehension::ComprehensionQualifier;
use conjure_cp::ast::{Atom, Metadata, ReturnType};
use conjure_cp::ast::{Expression as Expr, Moo, SymbolTable};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::RuleEffect;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, register_rule,
};

use crate::shared::utils::replace_expression_generator_source;

/// `[e | i <- A union B] ~~> flatten([[e | i <- A], [e | i <- B, !(i in A)]])` for sets.
#[register_rule("Base", 8700, [Comprehension])]
fn union_set(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(_, comp) = expr else {
        return Err(RuleNotApplicable);
    };
    // A minimum or maximum needs one presence check for the whole union.
    // Splitting would require both branches to contribute a value.
    if !comp.kind.is_matrix()
        || matches!(
            comp.skip_operator,
            Some(ACOperatorKind::Min | ACOperatorKind::Max)
        )
    {
        return Err(RuleNotApplicable);
    }
    let (_, gen_decl, (a, b)) = comp
        .matching_generators(|source| match source {
            Expr::Union(_, a, b)
                if matches!(source.try_return_type(), Some(ReturnType::Set(_))) =>
            {
                Some((a.clone(), b.clone()))
            }
            _ => None,
        })
        .next()
        .ok_or(RuleNotApplicable)?;
    // [ return_expr | i <- A, guards...] part
    let (comprehension1, _) =
        replace_expression_generator_source(comp.as_ref(), &gen_decl, a.clone().into());

    // [ return_expr | i <- B, !(i in A), guards...] part
    let (mut comprehension2, b_ptr) =
        replace_expression_generator_source(comp.as_ref(), &gen_decl, b.into());

    // add the condition !(i in A)
    comprehension2
        .qualifiers
        .push(ComprehensionQualifier::Condition(Expr::Not(
            Metadata::new(),
            Moo::new(Expr::In(
                Metadata::new(),
                Moo::new(Expr::Atomic(Metadata::new(), Atom::new_ref(b_ptr))),
                a,
            )),
        )));

    Ok(RuleEffect::pure(Expr::Flatten(
        Metadata::new(),
        None,
        Moo::new(into_matrix_expr!(vec![
            Expr::Comprehension(Metadata::new(), comprehension1.into()),
            Expr::Comprehension(Metadata::new(), comprehension2.into())
        ])),
    )))
}
