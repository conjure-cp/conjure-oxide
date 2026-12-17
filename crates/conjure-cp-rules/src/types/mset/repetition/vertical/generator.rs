use super::super::MSetRepetition;
use conjure_cp::ast::ReprLookup;
use conjure_cp::ast::{
    Atom, DeclarationPtr, Expression as Expr, Metadata, Moo, Reference, SymbolTable,
    comprehension::ComprehensionQualifier,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{domain_int, range};
use uniplate::{Biplate, Uniplate};

/// Substitute the value at the active slot for the generator variable.
fn replace_reference(expr: Expr, old: &DeclarationPtr, replacement: &Expr) -> Expr {
    expr.transform(&|candidate| match candidate {
        Expr::Atomic(_, Atom::Reference(reference)) if reference.ptr() == old => {
            replacement.clone()
        }
        other => other,
    })
}

/// Iterate repetition multisets by active slots, retaining repeated values.
/// `[f(x) | x <- m] ~~> []` when the largest possible multiset is empty.
#[register_rule("Base", 8639, [Comprehension])]
fn lower_repetition_mset_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };
    let Some((position, old, repr)) = comprehension
        .represented_generator::<MSetRepetition, _>(ReprLookup::SelectedOrStored, Clone::clone)
    else {
        return Err(RuleNotApplicable);
    };
    if repr.cardinality.1 == 0 {
        return Ok(RuleEffect::pure(conjure_cp::into_matrix_expr![]));
    }

    let max = repr.cardinality.1;
    let index = DeclarationPtr::new_quantified(old.name().clone(), domain_int!(1..max));
    let index_expr = Expr::from(Reference::new(index.clone()));
    let value = repr.slot_expr_at(index_expr.clone());
    let active = Expr::Leq(
        Metadata::new(),
        Moo::new(index_expr),
        Moo::new(repr.cardinality_expr()),
    );
    let mut result = comprehension.as_ref().clone();
    result.symbols = result.symbols.detach();
    result.return_expression = replace_reference(result.return_expression, &old, &value);
    result.qualifiers = result
        .qualifiers
        .into_iter()
        .map(|q| q.transform_bi(&|e: Expr| replace_reference(e, &old, &value)))
        .collect();
    result.qualifiers.splice(
        position..=position,
        [
            ComprehensionQualifier::Generator { ptr: index.clone() },
            ComprehensionQualifier::Condition(active),
        ],
    );
    result.symbols.write().update_insert(index);
    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(result),
    )))
}
