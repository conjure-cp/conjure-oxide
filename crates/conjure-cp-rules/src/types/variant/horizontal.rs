use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Field, GroundDomain, Literal, Metadata, Moo,
    ReturnType, SymbolTable, enumerated::EnumVariant, unnamed::UnnamedValue,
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
    let value = padding(&ty).ok_or(RuleNotApplicable)?;
    Ok(Reduction::pure(Expr::Bubble(
        Metadata::new(),
        Moo::new(value.into()),
        Moo::new(false.into()),
    )))
}

/// A value of the underlying type, used only under a false guard. The
/// annotated domain is empty, so enumerating that domain cannot supply one.
fn padding(ty: &ReturnType) -> Option<Literal> {
    use AbstractLiteral as A;
    use ReturnType as T;
    let field = |f: &Field<ReturnType>| {
        Some(Field {
            name: f.name.clone(),
            value: padding(&f.value)?,
        })
    };
    Some(Literal::AbstractLiteral(match ty {
        T::Bool => return Some(false.into()),
        T::Int => return Some(0.into()),
        T::Tuple(fields) => A::Tuple(fields.iter().map(padding).collect::<Option<_>>()?),
        T::Record(fields) => A::Record(fields.iter().map(field).collect::<Option<_>>()?),
        T::Variant(fields) => A::Variant(Moo::new(fields.iter().find_map(field)?)),
        T::Matrix(_) => A::Matrix(vec![], Moo::new(GroundDomain::Int(vec![], None))),
        T::Set(_) => A::Set(vec![]),
        T::MSet(_) => A::MSet(vec![]),
        T::Sequence(_) => A::Sequence(vec![]),
        T::Function(..) => A::Function(vec![]),
        T::Relation(_) => A::Relation(vec![]),
        T::Partition(_) => A::Partition(vec![]),
        T::Permutation(_) => A::Permutation(vec![]),
        T::EnumeratedType(t) if !t.is_empty() => {
            return Some(Literal::EnumVariant(EnumVariant::new(t.clone(), 0)));
        }
        T::UnnamedType(t) if t.size > 0 => {
            return Some(Literal::Unnamed(UnnamedValue {
                ty: t.clone(),
                value: 1,
            }));
        }
        _ => return None,
    }))
}

/// Evaluate `active` when its variant operand is already a literal.
#[register_rule("ReprGeneral", 9800, [Active])]
fn variant_literal_active(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Active(_, subject, name) = expr else {
        return Err(RuleNotApplicable);
    };
    let active_name = match subject.as_ref() {
        Expr::AbstractLiteral(_, AbstractLiteral::Variant(field)) => &field.name,
        Expr::Atomic(
            _,
            Atom::Literal(conjure_cp::ast::Literal::AbstractLiteral(AbstractLiteral::Variant(
                field,
            ))),
        ) => &field.name,
        _ => return Err(RuleNotApplicable),
    };
    Ok(Reduction::pure(Expr::from(active_name == name)))
}

/// Different domains can assign different padding or ranks to the same value.
/// `x = y ~~> or([active(x,f) /\ active(y,f) /\ x[f] = y[f] | f <- commonFields])`.
#[register_rule("ReprGeneral", 9750, [Eq, Neq])]
fn compare_variant_domains(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::{into_matrix_expr, matrix_expr};
    let (a, b, negate) = crate::shared::utils::as_eq_or_neq(expr)?;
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
