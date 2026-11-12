use conjure_cp::{
    ast::{Atom, Domain, Expression as Expr, Metadata, Moo, Range, SymbolTable, serde::ObjId},
    matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};
use std::collections::HashSet;

/// `catchUndef({v @ c}, d)` ~~> `[d, v][toInt(c)]`.
///
/// The bubble rules turn a partial expression into its total form guarded by a definedness
/// condition, which is exactly what `catchUndef` needs: pick the value where the condition holds
/// and the default where it does not. A partial default is required only when selected.
#[register_rule("Base", 8800, [CatchUndef])]
fn catch_undef_bubble(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndef(_, inner, default) = expr else {
        return Err(RuleNotApplicable);
    };

    let (value, condition) = bubble_parts(inner).ok_or(RuleNotApplicable)?;
    let (default, default_condition) = match default.as_ref() {
        Expr::Bubble(_, value, condition) if value.is_safe() => (
            Moo::unwrap_or_clone(Moo::clone(value)),
            Some(Moo::unwrap_or_clone(Moo::clone(condition))),
        ),
        _ if is_total_resolving_lettings(default) => {
            (Moo::unwrap_or_clone(Moo::clone(default)), None)
        }
        _ => return Err(RuleNotApplicable),
    };
    let definedness = default_condition.map(|default_condition| {
        Expr::Or(
            Metadata::new(),
            Moo::new(matrix_expr![condition.clone(), default_condition]),
        )
    });
    let selected = Expr::UnsafeIndex(
        Metadata::new(),
        Moo::new(matrix_expr![default, value; Domain::int(vec![Range::Bounded(0, 1)])]),
        vec![Expr::ToInt(Metadata::new(), Moo::new(condition))],
    );
    let result = match definedness {
        Some(definedness) => {
            Expr::Bubble(Metadata::new(), Moo::new(selected), Moo::new(definedness))
        }
        None => selected,
    };
    Ok(RuleEffect::pure(result))
}

/// `catchUndef(e, d)` ~~> `e` when `e` is total.
///
/// Nothing wrapped the expression in a bubble, so it is defined everywhere and the default can
/// never be reached.
#[register_rule("Base", 8700, [CatchUndef])]
fn catch_undef_total(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndef(_, inner, _) = expr else {
        return Err(RuleNotApplicable);
    };

    if !is_total_resolving_lettings(inner) {
        return Err(RuleNotApplicable);
    }

    Ok(RuleEffect::pure(Moo::unwrap_or_clone(Moo::clone(inner))))
}

// Follow only alias heads; the copied payloads escape into the rewritten catch expression.
fn bubble_parts(expr: &Expr) -> Option<(Expr, Expr)> {
    fn inspect(expr: &Expr, resolving: &mut HashSet<ObjId>) -> Option<(Expr, Expr)> {
        match expr {
            Expr::Bubble(_, value, condition) => {
                if is_total_resolving_lettings(value) {
                    Some((
                        Moo::unwrap_or_clone(Moo::clone(value)),
                        Moo::unwrap_or_clone(Moo::clone(condition)),
                    ))
                } else {
                    // Wait for every partial child to reach the bubble head before consuming it.
                    let (value, inner_condition) = inspect(value, resolving)?;
                    Some((
                        value,
                        Expr::And(
                            Metadata::new(),
                            Moo::new(matrix_expr![
                                inner_condition,
                                Moo::unwrap_or_clone(Moo::clone(condition))
                            ]),
                        ),
                    ))
                }
            }
            Expr::Atomic(_, Atom::Reference(reference)) => {
                let id = reference.id();
                if !resolving.insert(id.clone()) {
                    return None;
                }
                let result = reference
                    .with_resolved_expression(|body| inspect(body, resolving))
                    .flatten();
                resolving.remove(&id);
                result
            }
            _ => None,
        }
    }
    inspect(expr, &mut HashSet::new())
}

// A reference is total only if any value-letting expression behind it is total too.
fn is_total_resolving_lettings(expr: &Expr) -> bool {
    fn inspect(expr: &Expr, resolving: &mut HashSet<ObjId>) -> bool {
        expr.is_safe()
            && !expr.any_expression(|child| {
                let Expr::Atomic(_, Atom::Reference(reference)) = child else {
                    return false;
                };
                let id = reference.id();
                if !resolving.insert(id.clone()) {
                    return true;
                }
                let total = reference
                    .with_resolved_expression(|body| inspect(body, resolving))
                    .unwrap_or(true);
                resolving.remove(&id);
                !total
            })
    }
    inspect(expr, &mut HashSet::new())
}
