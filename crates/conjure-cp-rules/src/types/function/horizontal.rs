use super::graph::defined;
use crate::shared::utils::{as_eq_or_neq, eq_or_neq};
use conjure_cp::ast::{
    AbstractLiteral, Atom, DeclarationKind, Domain, Expression as Expr, Literal, Metadata, Moo,
    PartialityAttr, Range, Reference, SymbolTable,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Compare function literals by their sets of key-image pairs.
#[register_rule("Base", 8700, [Eq, Neq])]
fn compare_function_literals(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs, neq) = as_eq_or_neq(expr)?;
    let mut guards = Vec::new();
    let lhs = function_literal_graph(lhs, &mut guards).ok_or(RuleNotApplicable)?;
    let rhs = function_literal_graph(rhs, &mut guards).ok_or(RuleNotApplicable)?;
    let comparison = eq_or_neq(neq, lhs, rhs);
    if guards.is_empty() {
        return Ok(RuleEffect::pure(comparison));
    }
    let defined = Expr::And(
        Metadata::new(),
        Moo::new(conjure_cp::into_matrix_expr![guards]),
    );
    Ok(RuleEffect::pure(Expr::Bubble(
        Metadata::new(),
        Moo::new(comparison),
        Moo::new(defined),
    )))
}

/// The graph of a function literal contains one row per mapping.
fn function_literal_graph(function: &Expr, guards: &mut Vec<Expr>) -> Option<Expr> {
    match function {
        Expr::AbstractLiteral(_, AbstractLiteral::Function(entries)) => {
            guards.extend(conjure_cp::ast::eval::function_literal_guards(entries));
            let rows = entries
                .iter()
                .map(|(key, image)| vec![key.clone(), image.clone()])
                .collect();
            Some(AbstractLiteral::Relation(rows).into())
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Function(entries))),
        ) => {
            let rows = entries
                .iter()
                .map(|(key, image)| vec![key.clone(), image.clone()])
                .collect();
            Some(Literal::from(AbstractLiteral::Relation(rows)).into())
        }
        Expr::Atomic(_, Atom::Reference(reference)) => {
            reference.with_alias_body(|body| function_literal_graph(body, guards))?
        }
        _ => None,
    }
}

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

/// Select a decision-valued image directly when all keys are known and distinct.
/// `function(1 --> x + 1)(1) ~~> x + 1` when the literal is defined.
fn known_image(function: &Expr, argument: &Expr) -> Option<Expr> {
    use conjure_cp::ast::{EssenceValueSet, eval_constant};
    let key = eval_constant(argument)?;
    function.with_resolved(|body| {
        let Expr::AbstractLiteral(_, AbstractLiteral::Function(entries)) = body else {
            return None;
        };
        if !body.is_safe_resolving_lettings() {
            return None;
        }
        let mut seen = EssenceValueSet::new();
        let mut result = None;
        for (source, image) in entries {
            let value = eval_constant(source)?;
            if value.essence_eq(&key) {
                result = Some(image);
            }
            if !seen.insert(value.into()) {
                return None;
            }
        }
        result.cloned()
    })?
}

/// Lower a function literal lookup, guarding arguments without a mapping.
/// Keep structured keys intact for the equality rules of their chosen representation.
/// `function(Red --> Circle)(x) ~~> Circle @ (x = Red)`.
#[register_rule("Base", 8400, [Image])]
fn image_constant_function(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Image(_, function, argument) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Some(image) = known_image(function, argument) {
        return Ok(RuleEffect::pure(image));
    }
    if argument.with_resolved(plain_total_argument) != Some(true) {
        return Err(RuleNotApplicable);
    }
    let Expr::Atomic(
        _,
        Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Function(entries))),
    ) = function.as_ref()
    else {
        let entries =
            conjure_cp::ast::eval::function_mappings(function).ok_or(RuleNotApplicable)?;
        if entries.is_empty()
            || entries.iter().any(|(key, value)| {
                !key.is_safe_resolving_lettings() || !value.is_safe_resolving_lettings()
            })
        {
            return Err(RuleNotApplicable);
        }
        let domain = expr.domain_of().ok_or(RuleNotApplicable)?;
        let agreement = conjure_cp::ast::eval::function_literal_guards(&entries).collect();
        return select_literal_image(entries, argument, domain, false, agreement, symbols);
    };
    if entries.is_empty() {
        return Err(RuleNotApplicable);
    }
    let by_key = conjure_cp::ast::distinct_mappings(entries.iter().collect())
        .map_err(|_| RuleNotApplicable)?;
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
    let Some((_, padding)) = rows_in_domain.first() else {
        return Ok(RuleEffect::pure(Expr::Bubble(
            Metadata::new(),
            Moo::new(Expr::from(entries[0].1.clone())),
            Moo::new(Expr::from(false)),
        )));
    };
    let total = domain.len_usize() == Ok(rows_in_domain.len());

    let image_domain = match padding {
        Literal::Bool(_) => Domain::bool(),
        Literal::Int(_) => Domain::int(
            rows_in_domain
                .iter()
                .map(|(_, value)| match value {
                    Literal::Int(n) => Some(Range::Single(*n)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or(RuleNotApplicable)?,
        ),
        Literal::EnumVariant(member) => member.ty.to_domain(),
        Literal::Unnamed(member) => {
            conjure_cp::ast::GroundDomain::UnnamedType(member.ty.clone()).into()
        }
        // Infer the shape from all images, including fields absent from the first one.
        Literal::AbstractLiteral(_) => expr.domain_of().ok_or(RuleNotApplicable)?,
    };
    let entries = rows_in_domain
        .into_iter()
        .map(|(k, v)| (k.clone().into(), v.clone().into()))
        .collect();
    select_literal_image(entries, argument, image_domain, total, Vec::new(), symbols)
}

/// Select an image from a nonempty list of mappings. Use the first image
/// as padding if the key is absent or the mappings disagree.
/// `image(function(1 --> x), i) ~~> {v @ i = 1}` with `v = x`.
fn select_literal_image(
    entries: Vec<(Expr, Expr)>,
    argument: &Moo<Expr>,
    image_domain: conjure_cp::ast::DomainPtr,
    total: bool,
    agreement: Vec<Expr>,
    symbols: &SymbolTable,
) -> ApplicationResult {
    let mut symbols = symbols.clone();
    // Share a computed key across the rows, in particular the result of another lookup.
    let mut constraints = Vec::new();
    let key_var;
    let argument = if let Some((key, definition)) =
        crate::shared::utils::to_aux_var_in(argument, &mut symbols)
    {
        constraints.push(definition);
        key_var = Moo::new(Expr::from(key));
        &key_var
    } else {
        argument
    };
    let value = Expr::from(Reference::new(symbols.gen_find_auxiliary(&image_domain)));
    let mut rows = Vec::with_capacity(entries.len());
    let mut matches_for_guard = Vec::new();
    let padding = entries[0].1.clone();
    let valid = (!agreement.is_empty()).then(|| {
        Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::into_matrix_expr![agreement]),
        )
    });
    for (key, image) in entries {
        let matches = Expr::Eq(Metadata::new(), argument.clone(), Moo::new(key));
        let matches = if let Some(valid) = &valid {
            Expr::And(
                Metadata::new(),
                Moo::new(conjure_cp::matrix_expr![valid.clone(), matches]),
            )
        } else {
            matches
        };
        if !total {
            matches_for_guard.push(matches.clone());
        }
        rows.push(Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![
                matches,
                Expr::Eq(Metadata::new(), Moo::new(value.clone()), Moo::new(image)),
            ]),
        ));
    }
    let result = if total {
        value
    } else {
        let defined = Expr::Or(
            Metadata::new(),
            Moo::new(conjure_cp::into_matrix_expr![matches_for_guard]),
        );
        // Give unmapped arguments a unique auxiliary value without making the lookup defined.
        rows.push(Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![
                Expr::Not(Metadata::new(), Moo::new(defined.clone())),
                Expr::Eq(Metadata::new(), Moo::new(value.clone()), Moo::new(padding)),
            ]),
        ));
        Expr::Bubble(Metadata::new(), Moo::new(value), Moo::new(defined))
    };
    constraints.push(Expr::Or(
        Metadata::new(),
        Moo::new(conjure_cp::into_matrix_expr![rows]),
    ));
    Ok(RuleEffect::new(result, constraints, symbols))
}

/// Check whether an argument can be used in a solver equality and is always defined.
fn plain_total_argument(argument: &Expr) -> bool {
    match argument {
        Expr::Atomic(_, Atom::Literal(_)) => true,
        Expr::Atomic(_, Atom::Reference(reference)) => matches!(
            &*reference.ptr().kind(),
            DeclarationKind::Find(_) | DeclarationKind::FindAuxiliary(_)
        ),
        Expr::AbstractLiteral(..) => argument.is_safe_resolving_lettings(),
        // Wait for any guards before sharing a computed key across the mappings.
        Expr::SafeIndex(..)
        | Expr::Sum(..)
        | Expr::Minus(..)
        | Expr::Product(..)
        | Expr::SafeDiv(..)
        | Expr::SafeMod(..)
        | Expr::SafePow(..)
        | Expr::Neg(..)
        | Expr::Abs(..)
        | Expr::ToInt(..) => argument.is_safe_resolving_lettings(),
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

/// Compare partial functions by definedness and the images at their shared keys.
/// `f = g ~~> and([ (k in defined(f)) = (k in defined(g)) /\
/// ((k in defined(f)) -> f(k) = g(k)) | k : K ])` over both key domains.
#[register_rule("Minion", 8500, [Eq, Neq])]
fn compare_functions(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{EssenceValue, EssenceValueSet};
    use conjure_cp::{essence_expr, into_matrix_expr};
    let (a, b, negate) = as_eq_or_neq(expr)?;
    if !matches!(a, Expr::Atomic(_, Atom::Reference(_)) | Expr::Restrict(..))
        || !matches!(b, Expr::Atomic(_, Atom::Reference(_)) | Expr::Restrict(..))
        || !matches!(
            a.try_return_type(),
            Some(conjure_cp::ast::ReturnType::Function(..))
        )
    {
        return Err(RuleNotApplicable);
    }
    let mut keys = EssenceValueSet::new();
    for f in [a, b] {
        let (_, from, _) = f
            .domain_of()
            .and_then(|d| d.as_function())
            .ok_or(RuleNotApplicable)?;
        keys.extend(
            from.values()
                .map_err(|_| RuleNotApplicable)?
                .map(EssenceValue::from),
        );
    }
    let mut conditions = Vec::new();
    for key in keys {
        let k = Moo::new(Expr::from(key.as_ref().clone()));
        let (left, right) = (defined(a, &k), defined(b, &k));
        let image = |f: &Expr| Expr::Image(Metadata::new(), Moo::new(f.clone()), k.clone());
        conditions.push(essence_expr!(&left = &right));
        let same = Expr::Eq(Metadata::new(), Moo::new(image(a)), Moo::new(image(b)));
        conditions.push(Expr::Imply(Metadata::new(), Moo::new(left), Moo::new(same)));
    }
    let equal = Expr::And(Metadata::new(), Moo::new(into_matrix_expr![conditions]));
    Ok(RuleEffect::pure(if negate {
        essence_expr!(!&equal)
    } else {
        equal
    }))
}

/// `range(function(k --> x, l --> y)) ~~> {x, y}` when equal keys have equal images.
#[register_rule("Minion", 8900, [Range])]
fn range_of_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Range(_, function) = expr else {
        return Err(RuleNotApplicable);
    };
    function
        .with_resolved(|body| {
            let Expr::AbstractLiteral(_, AbstractLiteral::Function(entries)) = body else {
                return Err(RuleNotApplicable);
            };
            let images = AbstractLiteral::Set(entries.iter().map(|(_, v)| v.clone()).collect());
            let guards: Vec<_> = conjure_cp::ast::eval::function_literal_guards(entries).collect();
            if guards.is_empty() {
                return Ok(RuleEffect::pure(images.into()));
            }
            let condition = Expr::And(
                Metadata::new(),
                Moo::new(conjure_cp::into_matrix_expr![guards]),
            );
            Ok(RuleEffect::pure(Expr::Bubble(
                Metadata::new(),
                Moo::new(images.into()),
                Moo::new(condition),
            )))
        })
        .ok_or(RuleNotApplicable)?
}
