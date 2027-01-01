use conjure_cp::{
    ast::{Atom, Definedness, Expression as Expr, Literal, Metadata, Moo, ReturnType, SymbolTable},
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// `catchUndefined({v @ c}, d) ~~> if c then v else d`.
/// `catchUndefined({v @ false}, d) ~~> d` even when v has no representation.
/// A partial default need only be defined when selected.
/// For Boolean `b`, `catchUndefined(b, d) ~~> b` since a failed guard gives false.
#[register_rule("Base", 8800, [CatchUndefined])]
fn catch_undefined_bubble(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndefined(_, inner, default) = expr else {
        return Err(RuleNotApplicable);
    };

    if inner.try_return_type() == Some(ReturnType::Bool) {
        return Ok(RuleEffect::pure(inner.as_ref().clone()));
    }

    let (value, condition) = match inner.definedness() {
        Definedness::Undefined => return Ok(RuleEffect::pure(default.as_ref().clone())),
        Definedness::Guarded { value, guard } => (value, guard),
        _ => return Err(RuleNotApplicable),
    };
    if let Expr::Atomic(_, Atom::Literal(Literal::Bool(defined))) = condition.as_ref() {
        return Ok(RuleEffect::pure(if *defined {
            Moo::unwrap_or_clone(value)
        } else {
            default.as_ref().clone()
        }));
    }
    // An integer default can occur inside a scalar letting generated
    // after representation selection. Finish the selection in place.
    if expr.try_return_type() == Some(ReturnType::Int) {
        return super::matching::select_integer(&condition, &value, default);
    }
    Ok(RuleEffect::pure(Expr::IfThenElse(
        Metadata::new(),
        condition,
        value,
        default.clone(),
    )))
}

/// `catchUndefined(e, d)` ~~> `e` when `e` is total.
#[register_rule("Base", 8700, [CatchUndefined])]
fn catch_undefined_total(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndefined(_, inner, _) = expr else {
        return Err(RuleNotApplicable);
    };

    if !matches!(inner.definedness(), Definedness::Total) {
        return Err(RuleNotApplicable);
    }

    Ok(RuleEffect::pure(Moo::unwrap_or_clone(Moo::clone(inner))))
}
