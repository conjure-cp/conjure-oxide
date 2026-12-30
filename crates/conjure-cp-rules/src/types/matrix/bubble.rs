use conjure_cp::ast::{
    AbstractLiteral, Atom, DomainPtr, GroundDomain, Literal, Metadata, Range, eval_constant,
};
use conjure_cp::ast::{Expression, Moo, SliceIndex, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError, ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect,
    register_rule,
};
use conjure_cp::{bug, into_matrix_expr};
use itertools::{Itertools as _, izip};

/// Whether an index expression is provably inside or outside a target domain.
#[derive(Debug, PartialEq, Eq)]
enum MembershipProof {
    AlwaysIn,
    AlwaysOut,
    Unknown,
}

/// Tries to prove whether `index` is always in, always out, or unknown for `domain`.
fn expression_membership_proof(
    domain: &GroundDomain,
    index: &Expression,
) -> Result<MembershipProof, ApplicationError> {
    // An empty axis excludes every coordinate, even for domains
    // such as enumerations which do not implement intersection.
    if domain.length() == Ok(0) {
        return Ok(MembershipProof::AlwaysOut);
    }
    let Some(index_domain) = index.domain_of().and_then(|domain| domain.resolve().ok()) else {
        return Ok(MembershipProof::Unknown);
    };

    let Ok(intersection) = index_domain.as_ref().intersect(domain) else {
        return Ok(MembershipProof::Unknown);
    };

    if normalise_int_domain(&intersection) == normalise_int_domain(index_domain.as_ref()) {
        return Ok(MembershipProof::AlwaysIn);
    }

    if intersection.length() == Ok(0) {
        return Ok(MembershipProof::AlwaysOut);
    }

    Ok(MembershipProof::Unknown)
}

/// Normalises integer domains so equivalent range partitions compare equal.
fn normalise_int_domain(domain: &GroundDomain) -> GroundDomain {
    match domain {
        GroundDomain::Int(ranges, representation) => GroundDomain::Int(
            Range::squeeze(
                &ranges
                    .iter()
                    .map(|range| Range::new(range.low().copied(), range.high().copied()))
                    .collect_vec(),
            ),
            representation.clone(),
        ),
        _ => domain.clone(),
    }
}

/// Builds the bubble condition needed to make an unsafe index operation safe.
fn index_bubble_condition(
    index_domains: &[Moo<GroundDomain>],
    indices: &[Expression],
) -> Result<Option<Expression>, ApplicationError> {
    let mut bubble_constraints = vec![];

    for (domain, index) in izip!(index_domains, indices) {
        match eval_constant(index) {
            Some(lit) => match domain
                .contains(&lit)
                .map_err(|_| ApplicationError::DomainError)?
            {
                true => {}
                false => {
                    return Ok(Some(Expression::Atomic(Metadata::new(), Atom::from(false))));
                }
            },
            None => match expression_membership_proof(domain.as_ref(), index)? {
                MembershipProof::AlwaysIn => {}
                MembershipProof::AlwaysOut => {
                    return Ok(Some(Expression::Atomic(Metadata::new(), Atom::from(false))));
                }
                MembershipProof::Unknown => bubble_constraints.push(Expression::InDomain(
                    Metadata::new(),
                    Moo::new(index.clone()),
                    DomainPtr::from(domain.clone()),
                )),
            },
        }
    }

    Ok(conjoin_guards(bubble_constraints))
}

/// Omit the bubble entirely when all selectors are known to be valid.
fn conjoin_guards(mut checks: Vec<Expression>) -> Option<Expression> {
    match checks.len() {
        0 => None,
        1 => checks.pop(),
        _ => Some(Expression::And(
            Metadata::new(),
            Moo::new(into_matrix_expr![checks]),
        )),
    }
}

/// Wait for expansion before checking the bounds of a comprehension. Its
/// provisional index domain starts at one but has no upper bound yet.
fn access_domain(subject: &Expression) -> Result<Moo<GroundDomain>, ApplicationError> {
    let domain = subject
        .domain_of()
        .ok_or(ApplicationError::DomainError)?
        .resolve()
        .map_err(|_| RuleNotApplicable)?;
    let GroundDomain::Matrix(inner, axes, repr) = domain.as_ref() else {
        return Ok(domain);
    };
    if axes.iter().all(|axis| axis.length().is_ok()) {
        return Ok(domain);
    }
    let bounded = conjure_cp::ast::matrix::bound_index_domains_of_expr(subject);
    match bounded {
        Some(axes) => Ok(Moo::new(GroundDomain::Matrix(
            inner.clone(),
            axes,
            repr.clone(),
        ))),
        // Wait for nested row comprehensions to supply their upper bounds.
        None => Err(RuleNotApplicable),
    }
}

/// A matrix generator can discard its source even when the row is missing.
/// Keep the guards on the way to that row, including through aliases.
pub(super) fn generator_guard(source: &Expression) -> Result<Option<Expression>, ApplicationError> {
    fn collect(source: &Expression, checks: &mut Vec<Expression>) -> Result<(), ApplicationError> {
        source
            .with_resolved(|body| {
                let inner = match body {
                    Expression::UnsafeSlice(_, inner, selectors) => {
                        let domain = access_domain(inner)?;
                        let GroundDomain::Matrix(_, axes, _) = domain.as_ref() else {
                            return Err(RuleNotApplicable);
                        };
                        for (selector, axis) in selectors.iter().zip(axes) {
                            let Some(index) = selector.index() else {
                                continue;
                            };
                            if index.is_safe_resolving_lettings()
                                && expression_membership_proof(axis, index)?
                                    == MembershipProof::AlwaysIn
                            {
                                continue;
                            }
                            checks.push(Expression::InDomain(
                                Metadata::new(),
                                Moo::new(index.clone()),
                                axis.into(),
                            ));
                        }
                        inner
                    }
                    Expression::Bubble(_, inner, condition) => {
                        checks.push((**condition).clone());
                        inner
                    }
                    // Iterating over [row] requires row to be defined even
                    // when we discard it. Its labels may depend on a choice
                    // so comparing the whole matrix with itself is too early.
                    Expression::AbstractLiteral(_, AbstractLiteral::Matrix(rows, _)) => {
                        for row in rows {
                            if !row.is_safe_resolving_lettings() {
                                collect(row, checks)?;
                            }
                        }
                        return Ok(());
                    }
                    Expression::Flatten(_, _, inner)
                    | Expression::TypeAnnotation(_, inner, _)
                    | Expression::DomainAnnotation(_, inner, _)
                    | Expression::SafeSlice(_, inner, _) => inner,
                    _ => {
                        // Iteration can discard every entry. A missing image or an
                        // undefined cell still makes the source matrix undefined.
                        if !body.is_safe_resolving_lettings() {
                            let value = Moo::new(body.clone());
                            checks.push(Expression::Eq(Metadata::new(), value.clone(), value));
                        }
                        return Ok(());
                    }
                };
                collect(inner, checks)
            })
            .ok_or(RuleNotApplicable)?
    }
    let mut checks = vec![];
    collect(source, &mut checks)?;
    Ok(conjoin_guards(checks))
}

/// A value for a lookup under a false guard. Avoid enumerating compound domains.
pub(super) fn scalar_padding(element: &GroundDomain) -> Option<Expression> {
    match element {
        GroundDomain::Bool
        | GroundDomain::Int(..)
        | GroundDomain::EnumeratedType(..)
        | GroundDomain::UnnamedType(..) => element.values().ok()?.next().map(Expression::from),
        _ => None,
    }
}

/// Guard matrix access and use a value from the element domain for a known miss.
/// For example, `[1,2][0] ~~> {1 @ false}`. An enclosing lookup can then constrain
/// the key without emitting a solver constraint on an invalid index.
#[register_rule("Bubble", 6000, [UnsafeIndex])]
fn index_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let Expression::UnsafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };

    let domain = access_domain(subject)?;

    // TODO: tuple, this is a hack right now just to avoid the rule being applied to tuples, but could we safely modify the rule to
    // handle tuples as well?
    if matches!(domain.as_ref(), GroundDomain::Tuple(_, _))
        || matches!(domain.as_ref(), GroundDomain::Record(_, _))
    {
        return Err(RuleNotApplicable);
    }

    let GroundDomain::Matrix(element, index_domains, _) = domain.as_ref() else {
        bug!(
            "subject of an index expression should have a matrix domain. subject: {:?}, with domain: {:?}",
            subject,
            domain.as_ref()
        );
    };

    // An empty literal has no rows from which to recover the remaining
    // axes. The first empty axis already proves that the lookup fails.
    if indices.len() > index_domains.len()
        && index_domains.iter().any(|axis| axis.length() == Ok(0))
        && let Some(ty) = expr.try_return_type()
        && let Some(failed) = crate::shared::utils::undefined_value(&ty)
    {
        return Ok(RuleEffect::pure(failed));
    }

    // Selecting a whole row from a matrix of matrices may expose a
    // literal with both axes. Only the supplied coordinates need guards.
    let selected = index_domains
        .get(..indices.len())
        .ok_or(RuleNotApplicable)?;

    let index = || Expression::SafeIndex(Metadata::new(), subject.clone(), indices.clone());
    let Some(condition) = index_bubble_condition(selected, indices)? else {
        return Ok(RuleEffect::pure(index()));
    };

    let value = if indices.len() == index_domains.len()
        && matches!(
            condition,
            Expression::Atomic(_, Atom::Literal(Literal::Bool(false)))
        )
        && let Some(value) = scalar_padding(element)
    {
        value
    } else {
        index()
    };
    Ok(RuleEffect::pure(Expression::Bubble(
        Metadata::new(),
        Moo::new(value),
        Moo::new(condition),
    )))
}

/// Guard only scalar indices. Retain the original labels within each range.
/// For a matrix indexed from one, `m[i,2..3] ~~> {[m[i,2],m[i,3];int(2..3)] @ i in rows}`.
#[register_rule("Bubble", 6000, [UnsafeSlice])]
fn slice_to_bubble(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let Expression::UnsafeSlice(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };

    let domain = access_domain(subject)?;

    let GroundDomain::Matrix(_, index_domains, _) = domain.as_ref() else {
        bug!(
            "subject of a slice expression should have a matrix domain. subject: {:?}, with domain: {:?}",
            subject,
            domain
        );
    };

    assert_eq!(
        index_domains.len(),
        indices.len(),
        "in a slice expression, there should be the same number of indices as the subject has index domains"
    );

    let selectors: Vec<_> = indices.iter().map(|index| index.index().cloned()).collect();
    let (filtered_index_domains, filtered_indices): (Vec<_>, Vec<_>) =
        izip!(index_domains, &selectors)
            .filter_map(|(domain, index)| index.as_ref().map(|i| (domain.clone(), i.clone())))
            .unzip();
    let axes = indices
        .iter()
        .zip(index_domains)
        .map(|(selector, axis)| selector.restrict(axis))
        .collect::<Option<Vec<_>>>()
        .ok_or(RuleNotApplicable)?;
    let empty_axis = selectors
        .iter()
        .zip(&axes)
        .any(|(selector, axis)| selector.is_none() && axis.length() == Ok(0));
    // With no surviving cells there will be no lookup to carry the source's
    // guard. Let bubble_up lift it before discarding the source.
    if empty_axis
        && (!subject.is_safe_resolving_lettings()
            || filtered_indices
                .iter()
                .any(|index| !index.is_safe_resolving_lettings()))
    {
        return Err(RuleNotApplicable);
    }
    let new_expr = if empty_axis || indices.iter().any(SliceIndex::is_limited) {
        Moo::new(super::slice::expand_slice(subject, &selectors, &axes).ok_or(RuleNotApplicable)?)
    } else {
        Moo::new(Expression::SafeSlice(
            Metadata::new(),
            subject.clone(),
            selectors,
        ))
    };

    match index_bubble_condition(&filtered_index_domains, &filtered_indices)? {
        None => Ok(RuleEffect::pure(Moo::unwrap_or_clone(new_expr))),
        Some(condition) => Ok(RuleEffect::pure(Expression::Bubble(
            Metadata::new(),
            new_expr,
            Moo::new(condition),
        ))),
    }
}
