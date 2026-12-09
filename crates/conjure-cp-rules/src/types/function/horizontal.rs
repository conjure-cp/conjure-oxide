use conjure_cp::ast::{
    AbstractLiteral, Atom, DeclarationKind, Domain, Expression as Expr, Literal, Metadata, Moo,
    PartialityAttr, Range, Reference, SymbolTable,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// A total function defines every element of its argument domain, independently of its values
/// and of the representation chosen for it.
#[register_rule("Base", 8800, [Defined])]
fn defined_total_function(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Defined(_, function) = expr else {
        return Err(RuleNotApplicable);
    };
    // Preserve definedness conditions on function-valued expressions, such as an out-of-bounds
    // lookup of a total function, until their own lowering rules have run.
    if !matches!(function.as_ref(), Expr::Atomic(_, Atom::Reference(_))) {
        return Err(RuleNotApplicable);
    }
    let (attrs, domain, _) = function
        .domain_of()
        .and_then(|domain| domain.as_function())
        .ok_or(RuleNotApplicable)?;
    if attrs.partiality != PartialityAttr::Total {
        return Err(RuleNotApplicable);
    }
    let values = domain
        .resolve()
        .map_err(|_| RuleNotApplicable)?
        .values()
        .map_err(|_| RuleNotApplicable)?
        .collect();
    Ok(RuleEffect::pure(Expr::from(Literal::AbstractLiteral(
        AbstractLiteral::Set(values),
    ))))
}

/// Read a constant integer-valued function only when its keys cover the total argument domain.
#[register_rule("Base", 8400, [Image])]
fn image_constant_function(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Image(_, function, argument) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(
        _,
        Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Function(entries))),
    ) = function.as_ref()
    else {
        return Err(RuleNotApplicable);
    };
    if entries.is_empty()
        || !plain_total_argument(argument)
        || entries
            .iter()
            .any(|(key, value)| !plain_function_key(key) || !matches!(value, Literal::Int(_)))
    {
        return Err(RuleNotApplicable);
    }
    let mut by_key = entries.iter().collect::<Vec<_>>();
    by_key.sort_by(|a, b| a.0.essence_cmp(&b.0));
    if by_key
        .windows(2)
        .any(|pair| pair[0].0.essence_cmp(&pair[1].0).is_eq() && pair[0].1 != pair[1].1)
    {
        return Err(RuleNotApplicable);
    }

    by_key.dedup_by(|a, b| a.0.essence_cmp(&b.0).is_eq());
    let domain = argument
        .domain_of()
        .and_then(|domain| domain.resolve().ok())
        .ok_or(RuleNotApplicable)?;
    let mut rows_in_domain = Vec::new();
    for (key, value) in by_key {
        if domain.contains(key).map_err(|_| RuleNotApplicable)? {
            rows_in_domain.push((key, value));
        }
    }
    if rows_in_domain.is_empty() || domain.len_usize() != Ok(rows_in_domain.len()) {
        return Err(RuleNotApplicable);
    }

    let values = rows_in_domain
        .iter()
        .filter_map(|(_, value)| match value {
            Literal::Int(value) => Some(Range::Single(*value)),
            _ => None,
        })
        .collect();
    let mut symbols = symbols.clone();
    let value = Expr::from(Reference::new(
        symbols.gen_find_auxiliary(&Domain::int(values)),
    ));
    let mut rows = Vec::with_capacity(rows_in_domain.len());
    for (key, image) in rows_in_domain {
        let matches = Expr::Eq(
            Metadata::new(),
            argument.clone(),
            Moo::new(Expr::from(key.clone())),
        );
        rows.push(Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![
                matches,
                Expr::Eq(
                    Metadata::new(),
                    Moo::new(value.clone()),
                    Moo::new(Expr::from(image.clone()))
                ),
            ]),
        ));
    }
    // Every argument value has a unique image, so this definition never narrows its domain.
    Ok(RuleEffect::new(
        value,
        vec![Expr::Or(
            Metadata::new(),
            Moo::new(conjure_cp::into_matrix_expr![rows]),
        )],
        symbols,
    ))
}

/// Check whether a key can be compared by the generated equalities.
fn plain_function_key(value: &Literal) -> bool {
    match value {
        Literal::Int(_) | Literal::Bool(_) => true,
        Literal::AbstractLiteral(AbstractLiteral::Tuple(fields)) => {
            fields.iter().all(plain_function_key)
        }
        _ => false,
    }
}

/// Check whether an argument can be used in a solver equality and is always defined.
fn plain_total_argument(argument: &Expr) -> bool {
    match argument {
        Expr::Atomic(_, Atom::Literal(value)) => plain_function_key(value),
        Expr::Atomic(_, Atom::Reference(reference)) => matches!(
            &*reference.ptr().kind(),
            DeclarationKind::Find(_) | DeclarationKind::FindAuxiliary(_)
        ),
        Expr::AbstractLiteral(_, AbstractLiteral::Tuple(fields)) => {
            fields.iter().all(plain_total_argument)
        }
        Expr::SATInt(_, _, bits, _) => {
            bits.unwrap_matrix_unchecked_ref().is_some_and(|(bits, _)| {
                bits.iter().all(|bit| match bit {
                    Expr::Atomic(_, Atom::Literal(Literal::Bool(_))) => true,
                    Expr::Atomic(_, Atom::Reference(reference)) => matches!(
                        &*reference.ptr().kind(),
                        DeclarationKind::Find(_) | DeclarationKind::FindAuxiliary(_)
                    ),
                    _ => false,
                })
            })
        }
        _ => false,
    }
}

/// Membership in the defined entries of a position-based function layout. Undefined slots
/// contribute nothing, including their padding values when checking the function's range.
pub(super) fn membership_from_positions(
    member: &Expr,
    count: usize,
    value: impl Fn(i32) -> Expr,
    defined: impl Fn(i32) -> Expr,
) -> Expr {
    let alternatives: Vec<Expr> = (1..=count)
        .map(|index| {
            let index = index as i32;
            Expr::And(
                Metadata::new(),
                Moo::new(conjure_cp::matrix_expr![
                    Expr::Eq(
                        Metadata::new(),
                        Moo::new(member.clone()),
                        Moo::new(value(index))
                    ),
                    defined(index),
                ]),
            )
        })
        .collect();
    Expr::Or(
        Metadata::new(),
        Moo::new(conjure_cp::into_matrix_expr![alternatives]),
    )
}
