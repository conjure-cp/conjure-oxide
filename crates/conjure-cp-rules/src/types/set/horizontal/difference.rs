use crate::shared::utils::replace_expression_generator_source;
use conjure_cp::ast::comprehension::ComprehensionQualifier;
use conjure_cp::ast::{Atom, Metadata, ReturnType};
use conjure_cp::ast::{Expression as Expr, Moo, SymbolTable};
use conjure_cp::rule_engine::RuleEffect;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, register_rule,
};

/// `[e | i <- A - B] ~~> [e | i <- A, !(i in B)]` for sets.
#[register_rule("Base", 8700, [Comprehension])]
fn difference_set(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(_, comp) = expr else {
        return Err(RuleNotApplicable);
    };
    let (_, gen_decl, (a, b)) = comp
        .matching_generators(|source| match source {
            Expr::Difference(_, a, b)
                if matches!(source.try_return_type(), Some(ReturnType::Set(_))) =>
            {
                Some((a.clone(), b.clone()))
            }
            _ => None,
        })
        .next()
        .ok_or(RuleNotApplicable)?;
    // [ return_expr | i <- A, !(i in B), guards...]
    let (mut comprehension, a_ptr) =
        replace_expression_generator_source(comp.as_ref(), &gen_decl, a.into());

    // add the condition !(i in B)
    comprehension
        .qualifiers
        .push(ComprehensionQualifier::Condition(Expr::Not(
            Metadata::new(),
            Moo::new(Expr::In(
                Metadata::new(),
                Moo::new(Expr::Atomic(Metadata::new(), Atom::new_ref(a_ptr))),
                b,
            )),
        )));

    Ok(RuleEffect::pure(Expr::Comprehension(
        Metadata::new(),
        comprehension.into(),
    )))
}

/// `x in (a - b)` ~~> `x in a /\ !(x in b)`.
///
/// Membership is where set difference has to be lowered once anything other than a comprehension
/// generator gets to it first -- an equality between sets, say, which expands to memberships.
#[register_rule("Base", 8700, [In])]
fn membership_in_difference(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, collection) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::Difference(_, a, b) = collection.as_ref() else {
        return Err(RuleNotApplicable);
    };

    if matches!(a.try_return_type(), Some(ReturnType::MSet(_))) {
        return Err(RuleNotApplicable);
    }
    let in_a = Expr::In(Metadata::new(), member.clone(), a.clone());
    let in_b = Expr::In(Metadata::new(), member.clone(), b.clone());

    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(conjure_cp::matrix_expr![
            in_a,
            Expr::Not(Metadata::new(), Moo::new(in_b))
        ]),
    )))
}
