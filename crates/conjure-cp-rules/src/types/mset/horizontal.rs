use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, SymbolTable,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{into_matrix_expr, matrix_expr};

/// Count every matching position, including duplicates.
/// `freq(mset(a,b),x) ~~> toInt(a = x) + toInt(b = x)`.
/// `freq(toMSet(s),x) ~~> toInt(x in s)` since each member occurs once.
/// `freq(a union b,x) ~~> freq(a,x) + freq(b,x)` for multiset union.
#[register_rule("Base", 8700, [Freq])]
fn frequency(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Freq(_, multiset, member) = expr else {
        return Err(RuleNotApplicable);
    };
    let freq = |source| Expr::Freq(Metadata::new(), source, member.clone());
    let matches = |value| {
        let eq = Expr::Eq(Metadata::new(), Moo::new(value), member.clone());
        Expr::ToInt(Metadata::new(), Moo::new(eq))
    };
    let terms: Vec<Expr> = match multiset.as_ref() {
        Expr::Atomic(_, Atom::Reference(reference)) => {
            let value = reference
                .with_alias_body(Clone::clone)
                .ok_or(RuleNotApplicable)?;
            return Ok(RuleEffect::pure(freq(Moo::new(value))));
        }
        Expr::ToMSet(_, source) if expr.is_safe_resolving_lettings() => {
            let present = Expr::In(Metadata::new(), member.clone(), source.clone());
            return Ok(RuleEffect::pure(Expr::ToInt(
                Metadata::new(),
                Moo::new(present),
            )));
        }
        Expr::Union(_, a, b) => {
            let terms = matrix_expr![freq(a.clone()), freq(b.clone())];
            return Ok(RuleEffect::pure(Expr::Sum(
                Metadata::new(),
                Moo::new(terms),
            )));
        }
        Expr::Intersect(_, a, b) => {
            let terms = matrix_expr![freq(a.clone()), freq(b.clone())];
            return Ok(RuleEffect::pure(Expr::Min(
                Metadata::new(),
                Moo::new(terms),
            )));
        }
        Expr::Difference(_, a, b) => {
            let diff = Expr::Minus(
                Metadata::new(),
                Moo::new(freq(a.clone())),
                Moo::new(freq(b.clone())),
            );
            return Ok(RuleEffect::pure(Expr::Max(
                Metadata::new(),
                Moo::new(matrix_expr![diff, Expr::from(0)]),
            )));
        }
        // Let undefined operands bubble out before introducing Boolean equalities.
        Expr::AbstractLiteral(_, AbstractLiteral::MSet(values))
            if expr.is_safe_resolving_lettings() =>
        {
            values.iter().cloned().map(matches).collect()
        }
        Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::MSet(values))))
            if member.is_safe_resolving_lettings() =>
        {
            values
                .iter()
                .cloned()
                .map(Expr::from)
                .map(matches)
                .collect()
        }
        _ => return Err(RuleNotApplicable),
    };
    Ok(RuleEffect::pure(Expr::Sum(
        Metadata::new(),
        Moo::new(into_matrix_expr![terms]),
    )))
}

/// Count positions, including repetitions, once all entries are defined.
/// `|mset(x,y)| ~~> 2`.
#[register_rule("Minion", 8700, [Card])]
fn multiset_literal_size(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Card(_, source) = expr else {
        return Err(RuleNotApplicable);
    };
    source
        .with_resolved(|body| {
            let Expr::AbstractLiteral(_, AbstractLiteral::MSet(items)) = body else {
                return Err(RuleNotApplicable);
            };
            if !body.is_safe_resolving_lettings() {
                return Err(RuleNotApplicable);
            }
            let size = i32::try_from(items.len()).map_err(|_| RuleNotApplicable)?;
            Ok(RuleEffect::pure(size.into()))
        })
        .ok_or(RuleNotApplicable)?
}

/// Compare a multiset with a literal containing decision expressions.
/// `mset(x,y) = m ~~> |m| = 2 /\ freq(m,x) = freq(mset(x,y),x) /\ freq(m,y) = freq(mset(x,y),y)`
/// once both sides are defined. Equal sizes rule out extra values in `m`.
#[register_rule("Minion", 8700, [Eq])]
fn multiset_literal_equality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(_, lhs, rhs) = expr else {
        return Err(RuleNotApplicable);
    };
    for (literal, other) in [(lhs, rhs), (rhs, lhs)] {
        let comparison = literal.with_resolved(|body| {
            let Expr::AbstractLiteral(_, AbstractLiteral::MSet(items)) = body else {
                return None;
            };
            if !body.is_safe_resolving_lettings() || !other.is_safe_resolving_lettings() {
                return None;
            }
            let size = i32::try_from(items.len()).ok()?;
            let mut checks = vec![Expr::Eq(
                Metadata::new(),
                Moo::new(Expr::Card(Metadata::new(), other.clone())),
                Moo::new(size.into()),
            )];
            for item in items {
                let item = Moo::new(item.clone());
                let freq = |m| Moo::new(Expr::Freq(Metadata::new(), m, item.clone()));
                checks.push(Expr::Eq(
                    Metadata::new(),
                    freq(literal.clone()),
                    freq(other.clone()),
                ));
            }
            Some(Expr::And(
                Metadata::new(),
                Moo::new(into_matrix_expr![checks]),
            ))
        });
        if let Some(Some(result)) = comparison {
            return Ok(RuleEffect::pure(result));
        }
    }
    Err(RuleNotApplicable)
}

/// Compare multiplicities when the two storage layouts or alphabets differ.
/// `a = b ~~> forAll x : D . freq(a,x) = freq(b,x)` over both alphabets.
#[register_rule("Minion", 8550, [Eq])]
fn compare_multisets(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{EssenceValue, EssenceValueSet};

    let Expr::Eq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    let mut values = EssenceValueSet::new();
    for side in [a, b] {
        let Expr::Atomic(_, Atom::Reference(reference)) = side.as_ref() else {
            return Err(RuleNotApplicable);
        };
        let (_, alphabet) = reference
            .try_domain_of()
            .and_then(|d| d.as_mset())
            .ok_or(RuleNotApplicable)?;
        values.extend(
            alphabet
                .values()
                .map_err(|_| RuleNotApplicable)?
                .map(EssenceValue::from),
        );
    }
    let checks: Vec<_> = values
        .into_iter()
        .map(|value| {
            let item = Moo::new(Expr::from(value.as_ref().clone()));
            let freq = |side| Moo::new(Expr::Freq(Metadata::new(), side, item.clone()));
            Expr::Eq(Metadata::new(), freq(a.clone()), freq(b.clone()))
        })
        .collect();
    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(into_matrix_expr![checks]),
    )))
}

/// `a != b ~~> !(a = b)` for total multisets.
#[register_rule("Minion", 8600, [Neq])]
fn multiset_inequality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Neq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(
        a.try_return_type(),
        Some(conjure_cp::ast::ReturnType::MSet(_))
    ) || !expr.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    let equal = Expr::Eq(Metadata::new(), a.clone(), b.clone());
    Ok(RuleEffect::pure(Expr::Not(
        Metadata::new(),
        Moo::new(equal),
    )))
}

/// `|toMSet(s)| ~~> |s|` and `x in toMSet(s) ~~> x in s`.
/// `|a intersect b| ~~> sum([freq(a intersect b,x) | x : D])`.
/// `|toSet(a)| ~~> sum([toInt(freq(a,x)>0) | x : D])`.
/// `x in (a - b) ~~> freq(a - b,x) > 0` for finite multisets.
#[register_rule("Minion", 8900, [Card, In])]
fn multiset_operation(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (Expr::Card(_, source) | Expr::In(_, _, source)) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Expr::ToMSet(_, original) = source.as_ref() {
        return Ok(RuleEffect::pure(match expr {
            Expr::In(_, member, _) => Expr::In(Metadata::new(), member.clone(), original.clone()),
            _ => Expr::Card(Metadata::new(), original.clone()),
        }));
    }
    let (m, distinct) = match source.as_ref() {
        Expr::ToSet(_, m) => (m, true),
        Expr::Union(..) | Expr::Intersect(..) | Expr::Difference(..) => (source, false),
        _ => return Err(RuleNotApplicable),
    };
    if !matches!(
        m.try_return_type(),
        Some(conjure_cp::ast::ReturnType::MSet(_))
    ) {
        return Err(RuleNotApplicable);
    }
    let count = |value| Expr::Freq(Metadata::new(), m.clone(), value);
    let positive = |value| Expr::Gt(Metadata::new(), Moo::new(count(value)), Moo::new(0.into()));
    if let Expr::In(_, member, _) = expr {
        return Ok(RuleEffect::pure(positive(member.clone())));
    }
    if let Expr::Union(_, left, right) = m.as_ref()
        && !distinct
    {
        let card = |x| Expr::Card(Metadata::new(), x);
        return Ok(RuleEffect::pure(Expr::Sum(
            Metadata::new(),
            Moo::new(matrix_expr![card(left.clone()), card(right.clone())]),
        )));
    }
    let (_, inner) = m
        .domain_of()
        .and_then(|d| d.as_mset())
        .ok_or(RuleNotApplicable)?;
    let terms: Vec<_> = inner
        .values()
        .map_err(|_| RuleNotApplicable)?
        .map(|value| {
            let member = Moo::new(value.into());
            if distinct {
                Expr::ToInt(Metadata::new(), Moo::new(positive(member)))
            } else {
                count(member)
            }
        })
        .collect();
    Ok(RuleEffect::pure(Expr::Sum(
        Metadata::new(),
        Moo::new(into_matrix_expr![terms]),
    )))
}

/// `[f(x) | x <- a union b] ~~> [f(x) | x : D, i : int(1..maxSize), i <= freq(a union b,x)]`.
#[register_rule("Minion", 8800, [Comprehension])]
fn multiset_operation_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    crate::passes::comprehensions::membership::lower_membership_generator(expr, |source| {
        matches!(
            source,
            Expr::Union(..) | Expr::Intersect(..) | Expr::Difference(..) | Expr::ToMSet(..)
        ) && matches!(
            source.try_return_type(),
            Some(conjure_cp::ast::ReturnType::MSet(_))
        )
    })
}
