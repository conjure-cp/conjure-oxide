//! Normalisation of optimisation objectives before rewriting.

use crate::ast::{Atom, Expression, Metadata, Model, Moo, Reference};
use crate::bug;

/// Introduces an auxiliary find variable for an objective that is not a find reference,
/// and links it with an auxiliary declaration constraint.
///
/// Objectives that already refer to find variables (for example `minimising z`) are unchanged.
/// Only the objective's head alias chain is followed; its operands retain their references.
pub fn introduce_objective_auxiliary(mut model: Model) -> Model {
    let Some(objective) = model.objective.as_ref() else {
        return model;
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
        return model;
    }

    let Some(domain) = expr.domain_of() else {
        bug!(
            "objective expression has no domain and could not be introduced as an auxiliary variable: {expr}"
        );
    };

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

    model
}
