//! Normalisation of optimisation objectives before rewriting.

use crate::ast::comprehension::{ComprehensionQualifier, scope::detach_comprehension_scopes};
use crate::ast::serde::HasId;
use crate::ast::{
    Atom, Expression, Metadata, Model, Moo, Objective, OptimiseDirection, Reference,
    ResolvedReference, ReturnType, Typeable,
};
use crate::collections::HashSet;
use crate::into_matrix_expr;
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

    // Tightening may have emptied a decision domain. There is then no
    // feasible assignment and no interval to infer for e.g. x + y.
    if model.symbols().iter_local().any(|(_, declaration)| {
        declaration.as_find().is_some_and(|var| {
            var.domain
                .as_ground()
                .is_some_and(crate::ast::GroundDomain::is_known_empty)
        })
    }) {
        model.objective = None;
        model.add_constraint(false.into());
        return Ok(model);
    }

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

    let expr = expr.saturate_sum_uses().unwrap_or(expr);
    let domain = expr
        .domain_of()
        .ok_or_else(|| RewriteError::ObjectiveDomainUnavailable(expr.to_string()))?;

    // There are no feasible assignments when the objective is everywhere
    // undefined. Do not ask the solver to declare an empty auxiliary.
    if matches!(
        domain.as_ground(),
        Some(crate::ast::GroundDomain::Empty(crate::ast::ReturnType::Int))
    ) {
        model.objective = None;
        model.add_constraint(false.into());
        return Ok(model);
    }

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

/// Expand outer aliases while retaining each comprehension's local bindings.
pub fn expand_value_lettings(expr: &Expression) -> Expression {
    let component = detach_comprehension_scopes(expr.clone());
    let mut locals = HashSet::default();
    for node in component.universe() {
        if let Expression::Comprehension(_, comp) = node {
            for qualifier in &comp.qualifiers {
                if let ComprehensionQualifier::Letting { ptr } = qualifier {
                    locals.insert(ptr.id());
                }
            }
        }
    }

    component.transform(&|node| {
        if let Expression::Atomic(_, Atom::Reference(ref r)) = node
            && !locals.contains(&r.ptr().id())
            && let Ok(target) = r.resolve()
        {
            return match target {
                ResolvedReference::Value(_) => expand_value_lettings(&target.into_expression()),
                _ => target.into_expression(),
            };
        }
        node
    })
}

/// Lift the decisions of an expanded component in a separate comprehension scope.
pub fn lift_to_previous_solution(expr: &Expression) -> Expression {
    detach_comprehension_scopes(expr.clone()).transform(&|node| match node {
        Expression::Atomic(_, Atom::Reference(r)) if r.ptr().as_find().is_some() => {
            Expression::FromSolution(Metadata::new(), Moo::new(Atom::Reference(r)))
        }
        node => node,
    })
}

/// A dominance comparison must expose its `fromSolution` operands
/// before the solver substitutes a previous solution. Restrict this
/// traversal to the relation itself.
pub(crate) fn resolve_dominance_calls(expr: &Expression) -> Expression {
    expr.transform(&|node| match node {
        Expression::LettingApplication(_, call) => resolve_dominance_calls(&call.expand_value()),
        Expression::Pareto(_, objectives) => pareto_constraints(objectives),
        Expression::Atomic(_, Atom::Reference(ref r)) if node.depends_on_application() => {
            r.with_alias_body(resolve_dominance_calls).unwrap_or(node)
        }
        _ => node,
    })
}

/// Generate the weak comparisons and require a strict improvement in at
/// least one objective. Each objective must have type bool or int.
pub fn pareto_constraints(objectives: Vec<Objective>) -> Expression {
    let mut non_worsening = Vec::new();
    let mut strict_improvements = Vec::new();
    for Objective {
        direction,
        expression,
    } in objectives
    {
        let current = expand_value_lettings(&expression);
        let previous = lift_to_previous_solution(&current);
        let (weak, strict) = match current.return_type() {
            ReturnType::Bool => match direction {
                OptimiseDirection::Minimising => (
                    Expression::Imply(
                        Metadata::new(),
                        Moo::new(current.clone()),
                        Moo::new(previous.clone()),
                    ),
                    combine_with_and_or(
                        vec![
                            Expression::Not(Metadata::new(), Moo::new(current)),
                            previous,
                        ],
                        false,
                    ),
                ),
                OptimiseDirection::Maximising => (
                    Expression::Imply(
                        Metadata::new(),
                        Moo::new(previous.clone()),
                        Moo::new(current.clone()),
                    ),
                    combine_with_and_or(
                        vec![
                            current,
                            Expression::Not(Metadata::new(), Moo::new(previous)),
                        ],
                        false,
                    ),
                ),
            },
            ReturnType::Int => match direction {
                OptimiseDirection::Minimising => (
                    Expression::Leq(
                        Metadata::new(),
                        Moo::new(current.clone()),
                        Moo::new(previous.clone()),
                    ),
                    Expression::Lt(Metadata::new(), Moo::new(current), Moo::new(previous)),
                ),
                OptimiseDirection::Maximising => (
                    Expression::Geq(
                        Metadata::new(),
                        Moo::new(current.clone()),
                        Moo::new(previous.clone()),
                    ),
                    Expression::Gt(Metadata::new(), Moo::new(current), Moo::new(previous)),
                ),
            },
            _ => crate::bug!("expected a Boolean or integer Pareto component"),
        };
        non_worsening.push(weak);
        strict_improvements.push(strict);
    }
    non_worsening.push(combine_with_and_or(strict_improvements, true));
    combine_with_and_or(non_worsening, false)
}

fn combine_with_and_or(mut exprs: Vec<Expression>, is_or: bool) -> Expression {
    if exprs.len() == 1 {
        return exprs.pop().unwrap();
    }
    let items = Moo::new(into_matrix_expr![exprs]);
    if is_or {
        Expression::Or(Metadata::new(), items)
    } else {
        Expression::And(Metadata::new(), items)
    }
}

/// Return the current form of a component and whether it refers to a previous solution.
/// Leave constants and mixed expressions such as `fromSolution(x)+y` alone.
fn dominance_component(operand: &Expression) -> Option<(Expression, bool)> {
    use Expression as E;
    let mut current = false;
    let mut previous = false;
    for node in operand.universe() {
        match node {
            E::Atomic(_, Atom::Reference(r)) if r.ptr().as_find().is_some() => current = true,
            E::FromSolution(..) => previous = true,
            _ => {}
        }
    }
    match (current, previous) {
        (true, false) => Some((operand.clone(), false)),
        (false, true) => {
            let expr = detach_comprehension_scopes(operand.clone()).transform(&|node| match node {
                E::FromSolution(_, atom) => E::Atomic(Metadata::new(), Moo::unwrap_or_clone(atom)),
                node => node,
            });
            Some((expr, true))
        }
        _ => None,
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
    let mut components: Vec<(E, Reference)> = Vec::new();
    let mut replacements: Vec<(E, E)> = Vec::new();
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
            if replacements.iter().any(|(source, _)| source == operand) {
                continue;
            }
            let Some((current, previous)) = dominance_component(operand) else {
                continue;
            };
            let aux = if let Some((_, aux)) = components.iter().find(|(value, _)| *value == current)
            {
                aux.clone()
            } else {
                // Never assert a partial component as an unconditional equality.
                // For a default, a total fallback suffices.
                let required =
                    detach_comprehension_scopes(current.clone()).transform(&|node| match node {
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
                components.push((current, aux.clone()));
                aux
            };
            let replacement = if previous {
                E::FromSolution(Metadata::new(), Moo::new(Atom::Reference(aux)))
            } else {
                E::from(aux)
            };
            replacements.push((operand.clone(), replacement));
        }
    }
    model.dominance = Some(dominance.transform(&|node| {
        replacements
            .iter()
            .find(|(source, _)| *source == node)
            .map(|(_, replacement)| replacement.clone())
            .unwrap_or(node)
    }));
}
