use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, SymbolTable,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{into_matrix_expr, matrix_expr};

/// Count every matching position, including duplicates.
/// `freq(mset(a,b),x) ~~> toInt(a = x) + toInt(b = x)`.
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

/// `|a intersect b| ~~> sum([freq(a intersect b,x) | x : D])`.
/// `|toSet(a)| ~~> sum([toInt(freq(a,x)>0) | x : D])`.
/// `x in (a - b) ~~> freq(a - b,x) > 0` for finite multisets.
#[register_rule("Minion", 8900, [Card, In])]
fn multiset_operation(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (Expr::Card(_, source) | Expr::In(_, _, source)) = expr else {
        return Err(RuleNotApplicable);
    };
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
            Expr::Union(..) | Expr::Intersect(..) | Expr::Difference(..)
        ) && matches!(
            source.try_return_type(),
            Some(conjure_cp::ast::ReturnType::MSet(_))
        )
    })
}
