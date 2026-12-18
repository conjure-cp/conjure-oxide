use conjure_cp::{
    ast::{
        Atom, Expression as Expr, Metadata, Moo, SymbolTable, SymbolTablePtr,
        ac_operators::ACOperatorKind, comprehension::ComprehensionBuilder,
    },
    bug, into_matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

use super::{defer_set_lowering, membership::set_literal_elements};

/// Count unmatched occurrences, including repeats.
/// `a subsetEq b ~~> |a - b| = 0` for multisets.
#[register_rule("Minion", 8900, [SubsetEq])]
fn multiset_inclusion(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SubsetEq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(
        a.try_return_type(),
        Some(conjure_cp::ast::ReturnType::MSet(_))
    ) {
        return Err(RuleNotApplicable);
    }
    let extra = Expr::Difference(Metadata::new(), a.clone(), b.clone());
    let count = Expr::Card(Metadata::new(), Moo::new(extra));
    Ok(RuleEffect::pure(Expr::Eq(
        Metadata::new(),
        Moo::new(count),
        Moo::new(0.into()),
    )))
}

/// Check that every element on the left belongs to the set on the right.
#[register_rule("Base", 8700, [SubsetEq])]
fn subseteq_set(expr: &Expr, scope: &SymbolTable) -> ApplicationResult {
    match expr {
        Expr::SubsetEq(_, a, b)
            if !defer_set_lowering(a.as_ref())
                && !defer_set_lowering(b.as_ref())
                && !matches!(
                    a.try_return_type(),
                    Some(conjure_cp::ast::ReturnType::MSet(_))
                ) =>
        {
            if let Some(elements) = set_literal_elements(a) {
                let tests = elements
                    .into_iter()
                    .map(|element| Expr::In(Metadata::new(), Moo::new(element), b.clone()))
                    .collect();
                return Ok(RuleEffect::pure(Expr::And(
                    Metadata::new(),
                    Moo::new(into_matrix_expr![tests]),
                )));
            }
            let scope_ptr = SymbolTablePtr::new();
            *scope_ptr.write() = scope.clone();
            let mut comp_builder = ComprehensionBuilder::new(scope_ptr);

            let quant_name = comp_builder
                .generator_symboltable()
                .write()
                .clone()
                .gen_sym();

            comp_builder = comp_builder.expression_generator(quant_name.clone(), a.clone().into());
            let Some(quant_ptr) = comp_builder
                .generator_symboltable()
                .read()
                .lookup_local(&quant_name)
            else {
                bug!("Could not find quantified variable name in subseteq rule symbol table")
            };

            let return_expr = Expr::In(
                Metadata::new(),
                Moo::new(Expr::Atomic(Metadata::new(), Atom::new_ref(quant_ptr))),
                b.clone(),
            );

            let mut comp = comp_builder.with_return_value(return_expr);
            comp.skip_operator = Some(ACOperatorKind::And);

            Ok(RuleEffect::pure(Expr::And(
                Metadata::new(),
                Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(comp))),
            )))
        }
        _ => Err(RuleNotApplicable),
    }
}
