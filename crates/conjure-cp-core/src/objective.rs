//! Normalisation of optimisation objectives before rewriting.

use crate::ast::{Atom, Expression, Metadata, Model, Moo, Reference};
use crate::rule_engine::RewriteError;

/// Introduces an auxiliary find variable for an objective that is not a find reference,
/// and links it with an auxiliary declaration constraint.
///
/// Objectives that already refer to find variables (for example `minimising z`) are unchanged.
/// Only the objective's head alias chain is followed; its operands retain their references.
///
/// # Errors
/// Returns an error when the objective's domain cannot be inferred before lowering.
pub fn introduce_objective_auxiliary(mut model: Model) -> Result<Model, RewriteError> {
    let Some(objective) = model.objective.as_ref() else {
        return Ok(model);
    };

    let mut expr = objective.expression.clone();
    while let Expression::Atomic(_, Atom::Reference(reference)) = &expr
        && let Some(body) = reference.resolve_expression()
    {
        expr = body;
    }
    if matches!(
        &expr,
        Expression::Atomic(_, Atom::Reference(reference)) if reference.ptr().as_find().is_some()
    ) {
        model
            .objective
            .as_mut()
            .expect("objective is present")
            .expression = expr;
        return Ok(model);
    }

    let domain = expr
        .domain_of()
        .ok_or_else(|| RewriteError::ObjectiveDomainUnavailable(expr.to_string()))?;

    let mut symbols = model.symbols().clone();
    let decl = symbols.gen_find_auxiliary(&domain);
    let aux_reference = Expression::Atomic(Metadata::new(), Atom::new_ref(decl.clone()));
    let aux_constraint =
        Expression::AuxDeclaration(Metadata::new(), Reference::new(decl), Moo::new(expr));

    model.symbols_mut().extend(symbols);
    model.add_constraint(aux_constraint);
    model
        .objective
        .as_mut()
        .expect("objective should still be present")
        .expression = aux_reference;

    Ok(model)
}
