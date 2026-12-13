use conjure_cp::{
    ast::{Definedness, Domain, Expression as Expr, Metadata, Moo, Range, ReturnType, SymbolTable},
    matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// `catchUndef({v @ c}, d)` ~~> `[d, v][toInt(c)]`.
///
/// The bubble rules turn a partial expression into its total form guarded by a definedness
/// condition, which is exactly what `catchUndef` needs: pick the value where the condition holds
/// and the default where it does not. A partial default is required only when selected.
/// For Boolean `b`, `catchUndef(b, d) ~~> b`. The first Boolean expression
/// absorbs any failed guard as false, before the enclosing catch can use it.
#[register_rule("Base", 8800, [CatchUndef])]
fn catch_undef_bubble(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndef(_, inner, default) = expr else {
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

/// `catchUndef(e, d)` ~~> `e` when `e` is total.
#[register_rule("Base", 8700, [CatchUndef])]
fn catch_undef_total(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::CatchUndef(_, inner, _) = expr else {
        return Err(RuleNotApplicable);
    };

    if !matches!(inner.definedness(), Definedness::Total) {
        return Err(RuleNotApplicable);
    }

    Ok(RuleEffect::pure(Moo::unwrap_or_clone(Moo::clone(inner))))
}
