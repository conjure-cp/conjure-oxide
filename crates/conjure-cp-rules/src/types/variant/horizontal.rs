use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, ReturnType, SymbolTable,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect as Reduction, register_rule,
};

/// `active(v, f) ~~> false` and `v[f] ~~> {padding @ false}` if f has no values.
/// Both layouts omit these fields. Keep the original type for enclosing
/// projections and let the usual bubble rules handle the failed access.
#[register_rule("ReprGeneral", 9800, [Active, RecordField])]
fn empty_variant_alternative(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (Expr::Active(_, subject, name) | Expr::RecordField(_, subject, name)) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(_, Atom::Reference(reference)) = subject.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let omitted = reference
        .get_repr_as::<super::VariantComponents>()
        .is_some_and(|r| r.indices.get_by_left(name).is_none())
        || reference
            .get_repr_as::<super::VariantPacked>()
            .is_some_and(|r| r.indices.get_by_left(name).is_none());
    if !omitted {
        return Err(RuleNotApplicable);
    }
    if matches!(expr, Expr::Active(..)) {
        return Ok(Reduction::pure(false.into()));
    }
    let ty = expr.try_return_type().ok_or(RuleNotApplicable)?;
    crate::shared::utils::undefined_value(&ty)
        .map(Reduction::pure)
        .ok_or(RuleNotApplicable)
}

/// `variant { f = x }.f ~~> x`, also through a value letting.
/// Only select the active field. An inactive projection is partial.
#[register_rule("Base", 8700, [RecordField])]
fn variant_literal_field(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::RecordField(_, subject, name) = expr else {
        return Err(RuleNotApplicable);
    };
    let value = subject
        .with_resolved(|subject| match subject {
            Expr::AbstractLiteral(_, AbstractLiteral::Variant(field)) if &field.name == name => {
                Some(field.value.clone())
            }
            Expr::Atomic(
                _,
                Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Variant(field))),
            ) if &field.name == name => Some(Expr::from(field.value.clone())),
            _ => None,
        })
        .flatten()
        .ok_or(RuleNotApplicable)?;
    Ok(Reduction::pure(value))
}

/// `active(variant { f = x }, g) ~~> (f = g)`, also through a value letting.
#[register_rule("ReprGeneral", 9800, [Active])]
fn variant_literal_active(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Active(_, subject, name) = expr else {
        return Err(RuleNotApplicable);
    };
    let active = subject
        .with_resolved(|value| match value {
            Expr::AbstractLiteral(_, AbstractLiteral::Variant(field)) => Some(field.name == *name),
            Expr::Atomic(
                _,
                Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Variant(field))),
            ) => Some(field.name == *name),
            _ => None,
        })
        .flatten()
        .ok_or(RuleNotApplicable)?;
    Ok(Reduction::pure(active.into()))
}

/// `variant { A = x } = variant { A = y } ~~> x = y` for literal alternatives.
/// Different domains can assign different padding or ranks to the same value.
/// `x = y ~~> or([active(x,f) /\ active(y,f) /\ x[f] = y[f] | f <- commonFields])`.
#[register_rule("ReprGeneral", 9750, [Eq, Neq])]
fn compare_variant_domains(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::{into_matrix_expr, matrix_expr};
    let (a, b, negate) = crate::shared::utils::as_eq_or_neq(expr)?;
    if let Some((left, x)) = super::variant_literal(a)
        && let Some((right, y)) = super::variant_literal(b)
    {
        if left == right {
            return Ok(Reduction::pure(crate::shared::utils::eq_or_neq(
                negate, x, y,
            )));
        }
        // A different tag proves inequality only for defined values.
        let mut checks = Vec::new();
        if negate {
            x.require_value(&mut checks);
            y.require_value(&mut checks);
        }
        return Ok(Reduction::pure(if checks.is_empty() {
            negate.into()
        } else {
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(checks)))
        }));
    }
    if !matches!(a, Expr::Atomic(_, Atom::Reference(_)))
        || !matches!(b, Expr::Atomic(_, Atom::Reference(_)))
        || !matches!(a.try_return_type(), Some(ReturnType::Variant(_)))
    {
        return Err(RuleNotApplicable);
    }
    let fields = |x: &Expr| {
        x.domain_of()
            .and_then(|d| d.as_variant())
            .ok_or(RuleNotApplicable)
    };
    let left = fields(a)?;
    let right = fields(b)?;
    if left == right {
        return Err(RuleNotApplicable);
    }
    let mut terms = Vec::new();
    for field in left {
        if !right.iter().any(|r| r.name == field.name) {
            continue;
        }
        let active =
            |x: &Expr| Expr::Active(Metadata::new(), Moo::new(x.clone()), field.name.clone());
        let value =
            |x: &Expr| Expr::RecordField(Metadata::new(), Moo::new(x.clone()), field.name.clone());
        let same = Expr::Eq(Metadata::new(), Moo::new(value(a)), Moo::new(value(b)));
        terms.push(Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![active(a), active(b), same]),
        ));
    }
    let equal = Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![terms]));
    Ok(Reduction::pure(if negate {
        Expr::Not(Metadata::new(), Moo::new(equal))
    } else {
        equal
    }))
}
