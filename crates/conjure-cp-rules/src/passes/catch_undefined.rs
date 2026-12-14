use conjure_cp::{
    ast::{
        Atom, Definedness, Domain, Expression as Expr, Literal, Metadata, Moo, Range, ReturnType,
        SymbolTable,
    },
    matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// `catchUndefined({v @ c}, d) ~~> [d, v; int(0..1)][toInt(c)]`.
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
    let (default, default_condition) = match default.definedness() {
        Definedness::Total => (default.as_ref().clone(), None),
        Definedness::Guarded { value, guard } => (
            Moo::unwrap_or_clone(value),
            Some(Moo::unwrap_or_clone(guard)),
        ),
        Definedness::Undefined => {
            return Ok(RuleEffect::pure(Expr::Bubble(
                Metadata::new(),
                value,
                condition,
            )));
        }
        Definedness::Unknown => return Err(RuleNotApplicable),
    };
    let condition = Moo::unwrap_or_clone(condition);
    let value = Moo::unwrap_or_clone(value);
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
