//! Normalisation of optimisation objectives before rewriting.

use crate::ast::{Atom, Expression, Metadata, Model, Moo, Reference, ResolvedReference};
use crate::rule_engine::RewriteError;
use uniplate::Uniplate;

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

    let expr = match &objective.expression {
        Expression::Atomic(_, Atom::Reference(reference)) => reference.resolve()?.into_expression(),
        expr => expr.clone(),
    };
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

/// Expand aliases so each Pareto component only refers to the underlying decisions.
pub fn expand_value_lettings(expr: &Expression) -> Expression {
    rewrite_references(expr, false)
}

/// Evaluate the same component at a previous solution, including in comprehensions.
pub fn lift_to_previous_solution(expr: &Expression) -> Expression {
    rewrite_references(expr, true)
}

/// Expand aliases before lifting decision references to the previous solution.
fn rewrite_references(expr: &Expression, to_previous_solution: bool) -> Expression {
    let mut lifted = expr.clone();

    loop {
        let next = lifted.rewrite(&|subexpr| match subexpr {
            Expression::Atomic(_, Atom::Reference(ref reference)) => match reference.resolve() {
                Ok(ResolvedReference::Decision(target)) if to_previous_solution => {
                    Some(Expression::FromSolution(
                        Metadata::new(),
                        Moo::new(Atom::Reference(target.into_owned())),
                    ))
                }
                Ok(resolved) => Some(resolved.into_expression()),
                Err(_) => None,
            },
            _ => Some(subexpr),
        });

        if next == lifted {
            return lifted;
        }

        lifted = next;
    }
}

/// Name each total integer component in a comparison of two solutions.
/// `|parts(p)| > |parts(fromSolution(p))| ~~> n > fromSolution(n)`,
/// where `n =aux |parts(p)|`. Reparsed comprehensions have fresh bindings.
/// Lower each operand in its own scope, sharing identical components.
pub(crate) fn lower_dominance_components(model: &mut Model) {
    use Expression as E;
    let Some(dominance) = model.dominance.take() else {
        return;
    };
    let mut components: Vec<(E, E, Reference)> = Vec::new();
    let mut pending = vec![&dominance];
    while let Some(comparison) = pending.pop() {
        let (E::Leq(_, a, b) | E::Geq(_, a, b) | E::Lt(_, a, b) | E::Gt(_, a, b)) = comparison
        else {
            // A generator guard can mention local variables. Lifting it here
            // would put those variables outside their scope.
            if !matches!(comparison, E::Comprehension(..)) {
                comparison.for_each_expr_child(&mut |child| pending.push(child));
            }
            continue;
        };
        for operand in [a.as_ref(), b.as_ref()] {
            if matches!(operand, E::Atomic(..) | E::FromSolution(..)) {
                continue;
            }
            let current = operand.transform(&|node| match node {
                E::FromSolution(_, atom) => E::Atomic(Metadata::new(), Moo::unwrap_or_clone(atom)),
                node => node,
            });
            if components.iter().any(|(value, _, _)| *value == current) {
                continue;
            }
            let previous = lift_to_previous_solution(&current);
            // Keep mixed expressions such as fromSolution(x)+y intact.
            if current == previous || (*operand != current && *operand != previous) {
                continue;
            }
            // Never assert a partial component as an unconditional equality.
            // For a default, a total fallback suffices.
            let required = current.transform(&|node| match node {
                E::CatchUndefined(_, _, fallback) => Moo::unwrap_or_clone(fallback),
                node => node,
            });
            if !required.is_safe_resolving_lettings() {
                continue;
            }
            let Some(domain) = current.domain_of().filter(|d| d.is_int()) else {
                continue;
            };
            let aux = Reference::new(model.symbols_mut().gen_find_auxiliary(&domain));
            model.add_constraint(E::AuxDeclaration(
                Metadata::new(),
                aux.clone(),
                Moo::new(current.clone()),
            ));
            components.push((current, previous, aux));
        }
    }
    model.dominance = Some(dominance.transform(&|node| {
        for (current, previous, aux) in &components {
            if *current == node {
                return E::from(aux.clone());
            }
            if *previous == node {
                return E::FromSolution(Metadata::new(), Moo::new(Atom::Reference(aux.clone())));
            }
        }
        node
    }));
}
