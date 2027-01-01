use conjure_cp::{
    ast::Metadata,
    ast::{
        Atom, DeclarationKind, Expression, GroundDomain, Literal, Moo, Name, Reference, ReturnType,
        SymbolTable, Typeable, eval_constant,
    },
    into_matrix_expr, matrix_expr,
    rule_engine::{
        ApplicationError::{self, RuleNotApplicable},
        ApplicationResult, RuleEffect, register_rule, register_rule_set,
    },
};
use uniplate::Biplate;

use crate::shared::utils::rewrite_children;

register_rule_set!("Bubble", ("Base"));

// Bubble reduction rules

/// `(e : D) ~~> {e @ e in D}`. Keep the guard at this occurrence:
/// e.g. `!((x : D) = y) ~~> !(x in D /\ x = y)`.
/// A representation preference still applies to the annotated value.
#[register_rule("Base", 21000, [DomainAnnotation])]
fn domain_annotation_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let Expression::DomainAnnotation(_, inner, domain) = expr else {
        return Err(RuleNotApplicable);
    };
    // An empty matrix can carry an annotation to retain its hidden axes.
    // Keep it when constant evaluation has already checked membership.
    if eval_constant(expr).is_some() {
        return Err(RuleNotApplicable);
    }
    let value = if domain.has_representation_preference() || inner.is_empty_matrix_literal() {
        Moo::new(Expression::TypeAnnotation(
            Metadata::new(),
            inner.clone(),
            domain.clone(),
        ))
    } else {
        inner.clone()
    };
    let guard = Expression::InDomain(Metadata::new(), value.clone(), domain.clone());
    Ok(RuleEffect::pure(Expression::Bubble(
        Metadata::new(),
        value,
        Moo::new(guard),
    )))
}

/*
    Reduce bubbles with a boolean expression to a conjunction with their condition.

    e.g. (a / b = c) @ (b != 0) => (a / b = c) & (b != 0)
*/
#[register_rule("Bubble", 8900, [Bubble])]
fn expand_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    match expr {
        Expression::Bubble(_, a, b) if a.return_type() == ReturnType::Bool => {
            let a = Moo::unwrap_or_clone(Moo::clone(a));
            let b = Moo::unwrap_or_clone(Moo::clone(b));
            Ok(RuleEffect::pure(Expression::And(
                Metadata::new(),
                Moo::new(matrix_expr![a, b]),
            )))
        }
        _ => Err(ApplicationError::RuleNotApplicable),
    }
}

/// Lift non-Boolean guards to their consumer.
/// `((a / b) @ (b != 0)) = c ~~> (a / b = c) @ (b != 0)`.
#[register_rule("Bubble", 8800, [* / Bubble, * / Atomic / Reference])]
fn bubble_up(expr: &Expression, syms: &SymbolTable) -> ApplicationResult {
    // catchUndefined consumes definedness itself; lifting its bubble would bypass the fallback.
    // A comprehension may discard this element. Keep its definedness condition
    // inside the guard until the expander has decided which values contribute.
    //
    // also do not bubble bubbles inside bubbles, as this does nothing productive it just shuffles
    // the conditions around, shuffles them back, then gets stuck in a loop doing this ad infinitum
    if matches!(
        expr,
        Expression::Root(_, _)
            | Expression::Comprehension(..)
            | Expression::Bubble(_, _, _)
            | Expression::CatchUndefined(_, _, _)
            | Expression::IfThenElse(..)
    ) {
        return Err(RuleNotApplicable);
    }

    let mut bubbled_conditions = vec![];
    let mut followed_lettings = vec![];
    let (new_inner, num_changed) = rewrite_children(expr, |child| match child {
        Expression::Bubble(_, a, b) if a.return_type() != ReturnType::Bool => {
            let a = Moo::unwrap_or_clone(a);
            let b = Moo::unwrap_or_clone(b);
            bubbled_conditions.push(b);
            (a, true)
        }
        // A bubble in a value letting's body has nothing above it to escape into, so follow the
        // reference and lift it from here instead. Without this, `letting a be 2 / 0` leaves every
        // use of `a` an opaque reference all the way down to the solver adaptor.
        Expression::Atomic(_, Atom::Reference(ref reference)) => {
            let Some((inner, condition, name)) = bubbled_value_letting(reference) else {
                return (child, false);
            };
            bubbled_conditions.push(condition);
            followed_lettings.push(name);
            (inner, true)
        }
        child => (child, false),
    });
    if num_changed == 0 {
        return Err(ApplicationError::RuleNotApplicable);
    }

    // The value-letting guard walks every referenced name in the subtree, so keep it behind the
    // cheap direct-child check above. Most `bubble_up` attempts fail before this point. Lettings
    // this call has just followed are exempt: their bubble is the one being lifted. Defined
    // lettings, including total decision expressions, cannot hide another bubble.
    if expr.universe_bi().iter().any(|x: &Name| {
        !followed_lettings.contains(x)
            && syms.lookup(x).is_some_and(|x| {
                matches!(
                    &x.kind() as &DeclarationKind,
                    DeclarationKind::ValueLetting(value, _) if eval_constant(value).is_none() && !matches!(value.definedness(), conjure_cp::ast::Definedness::Total)
                )
            })
    }) {
        return Err(RuleNotApplicable);
    };

    if bubbled_conditions.len() == 1 {
        let new_expr = Expression::Bubble(
            Metadata::new(),
            Moo::new(new_inner),
            Moo::new(bubbled_conditions[0].clone()),
        );

        Ok(RuleEffect::pure(new_expr))
    } else {
        Ok(RuleEffect::pure(Expression::Bubble(
            Metadata::new(),
            Moo::new(new_inner),
            Moo::new(Expression::And(
                Metadata::new(),
                Moo::new(into_matrix_expr![bubbled_conditions]),
            )),
        )))
    }
}

/// The inner expression, bubble condition and name of a value letting whose body is a non-boolean
/// bubble, e.g. `letting a be 2 / 0`.
fn bubbled_value_letting(reference: &Reference) -> Option<(Expression, Expression, Name)> {
    let (inner, guard) = reference.with_alias_body(|body| {
        let Expression::Bubble(_, inner, condition) = body else {
            return None;
        };
        if inner.return_type() == ReturnType::Bool {
            return None;
        }
        Some((inner.as_ref().clone(), condition.as_ref().clone()))
    })??;
    Some((inner, guard, reference.name().clone()))
}

/// An empty minimum or maximum is undefined, including under `catchUndefined`.
#[register_rule("Bubble", 6000, [Min, Max])]
fn empty_extremum_is_undefined(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let (Expression::Min(_, elements) | Expression::Max(_, elements)) = expr else {
        return Err(RuleNotApplicable);
    };
    if !elements.is_empty_matrix_literal() {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expression::Bubble(
        Metadata::new(),
        Moo::new(0.into()),
        Moo::new(false.into()),
    )))
}

// Bubble applications

/// Converts an unsafe division to a safe division with a bubble condition.
///
/// ```text
///     a / b => (a / b) @ (b != 0)
/// ```
///
/// Division by zero is undefined and therefore not allowed, so we add a condition to check for it.
/// This condition is brought up the tree and expanded into a conjunction with the first
/// boolean-type expression it is paired with.

#[register_rule("Bubble", 6000, [UnsafeDiv])]
fn div_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    if eval_constant(expr).is_some() {
        return Err(RuleNotApplicable);
    }
    if let Expression::UnsafeDiv(_, a, b) = expr {
        // bubble bottom up
        if !a.is_safe() || !b.is_safe() {
            return Err(RuleNotApplicable);
        }

        return Ok(RuleEffect::pure(Expression::Bubble(
            Metadata::new(),
            Moo::new(Expression::SafeDiv(Metadata::new(), a.clone(), b.clone())),
            Moo::new(Expression::Neq(
                Metadata::new(),
                b.clone(),
                Moo::new(Expression::from(0)),
            )),
        )));
    }
    Err(ApplicationError::RuleNotApplicable)
}

/// Converts an unsafe mod to a safe mod with a bubble condition.
///
/// ```text
/// a % b => (a % b) @ (b != 0)
/// ```
///
/// Mod zero is undefined and therefore not allowed, so we add a condition to check for it.
/// This condition is brought up the tree and expanded into a conjunction with the first
/// boolean-type expression it is paired with.
///
#[register_rule("Bubble", 6000, [UnsafeMod])]
fn mod_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    if eval_constant(expr).is_some() {
        return Err(RuleNotApplicable);
    }
    if let Expression::UnsafeMod(_, a, b) = expr {
        // bubble bottom up
        if !a.is_safe() || !b.is_safe() {
            return Err(RuleNotApplicable);
        }

        return Ok(RuleEffect::pure(Expression::Bubble(
            Metadata::new(),
            Moo::new(Expression::SafeMod(Metadata::new(), a.clone(), b.clone())),
            Moo::new(Expression::Neq(
                Metadata::new(),
                b.clone(),
                Moo::new(Expression::from(0)),
            )),
        )));
    }
    Err(ApplicationError::RuleNotApplicable)
}

/// `a ** b ~~> SafePow(a,b) @ ((a != 0 \/ b != 0) /\ b >= 0)`.
/// If no pair has a defined result, use `0 @ false` so the guarded value
/// needs no auxiliary with an empty domain.
#[register_rule("Bubble", 6000, [UnsafePow])]
fn pow_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    if eval_constant(expr).is_some() {
        return Err(RuleNotApplicable);
    }
    if let Expression::UnsafePow(_, a, b) = expr {
        // bubble bottom up
        if !a.is_safe() || !b.is_safe() {
            return Err(RuleNotApplicable);
        }

        if expr
            .domain_of()
            .is_some_and(|d| matches!(d.as_ground(), Some(GroundDomain::Empty(ReturnType::Int))))
        {
            return Ok(RuleEffect::pure(Expression::Bubble(
                Metadata::new(),
                Moo::new(0.into()),
                Moo::new(false.into()),
            )));
        }

        return Ok(RuleEffect::pure(Expression::Bubble(
            Metadata::new(),
            Moo::new(Expression::SafePow(Metadata::new(), a.clone(), b.clone())),
            Moo::new(Expression::And(
                Metadata::new(),
                Moo::new(matrix_expr![
                    Expression::Or(
                        Metadata::new(),
                        Moo::new(matrix_expr![
                            Expression::Neq(
                                Metadata::new(),
                                a.clone(),
                                Moo::new(Atom::Literal(Literal::Int(0)).into()),
                            ),
                            Expression::Neq(
                                Metadata::new(),
                                b.clone(),
                                Moo::new(Atom::Literal(Literal::Int(0)).into()),
                            ),
                        ]),
                    ),
                    Expression::Geq(
                        Metadata::new(),
                        b.clone(),
                        Moo::new(Atom::Literal(Literal::Int(0)).into()),
                    ),
                ]),
            )),
        )));
    }
    Err(ApplicationError::RuleNotApplicable)
}

/// An enum endpoint has no predecessor/successor. Preserve that undefinedness until the
/// surrounding boolean expression (or catchUndefined) consumes it.
#[register_rule("Bubble", 6000, [Pred, Succ])]
fn enum_neighbour_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let (Expression::Pred(_, operand) | Expression::Succ(_, operand)) = expr else {
        return Err(RuleNotApplicable);
    };
    let Some(Literal::EnumVariant(value)) = eval_constant(operand) else {
        return Err(RuleNotApplicable);
    };
    let neighbour = if matches!(expr, Expression::Pred(_, _)) {
        value.pred()
    } else {
        value.succ()
    };
    if neighbour.is_some() {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expression::Bubble(
        Metadata::new(),
        operand.clone(),
        Moo::new(false.into()),
    )))
}

/// `factorial(-1) ~~> 0 @ false`. A negative argument has no factorial.
/// Leave non-negative values to constant evaluation, including overflow checks.
#[register_rule("Bubble", 6000, [Factorial])]
fn negative_factorial(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let Expression::Factorial(_, arg) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(eval_constant(arg), Some(Literal::Int(n)) if n < 0) {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expression::Bubble(
        Metadata::new(),
        Moo::new(0.into()),
        Moo::new(false.into()),
    )))
}
