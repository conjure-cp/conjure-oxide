//! Indexing and slicing a matrix literal.
//!
//! A literal has no representation to consult. Use its index domains to
//! interpret slices such as `a[..,1]` and nested lookups such as `m[m[2]]`.

use conjure_cp::ast::{
    AbstractLiteral, Domain, DomainPtr, Expression as Expr, GroundDomain, Literal, Metadata, Moo,
    SymbolTable, eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{essence_expr, into_matrix_expr};

/// Expand an open axis using its labels. Each cell uses a full index, so
/// selecting a row by a decision never needs a matrix-valued element constraint.
/// For example, `m[i,..] ~~> [m[i,3],m[i,4]; int(3..4)]`.
pub(crate) fn expand_slice(
    subject: &Moo<Expr>,
    dimensions: &[Option<Expr>],
    axes: &[Moo<GroundDomain>],
) -> Option<Expr> {
    fn build(
        subject: &Moo<Expr>,
        dimensions: &[Option<Expr>],
        axes: &[Moo<GroundDomain>],
        indices: &mut Vec<Expr>,
        padding: Option<&Expr>,
    ) -> Option<Expr> {
        let Some((dimension, rest)) = dimensions.split_first() else {
            if let Some(value) = padding {
                return Some(value.clone());
            }
            return Some(Expr::SafeIndex(
                Metadata::new(),
                subject.clone(),
                indices.clone(),
            ));
        };
        let (axis, tail) = axes.split_first()?;
        if let Some(index) = dimension {
            indices.push(index.clone());
            let result = build(subject, rest, tail, indices, padding);
            indices.pop();
            return result;
        }
        let mut entries = Vec::new();
        for label in axis.values().ok()? {
            indices.push(label.into());
            entries.push(build(subject, rest, tail, indices, padding)?);
            indices.pop();
        }
        Some(Expr::from(AbstractLiteral::Matrix(entries, axis.into())))
    }
    let mut missing = false;
    let mut empty = false;
    for (index, axis) in dimensions.iter().zip(axes) {
        if axis.length() == Ok(0) {
            missing |= index.is_some();
            empty |= index.is_none();
        }
    }
    let cell = || subject.domain_of()?.as_matrix().map(|(cell, _)| cell);
    // A fixed coordinate on an empty axis is guarded by false. There
    // is no element to select even if the coordinate is a decision.
    let padding = if missing && !empty {
        cell().and_then(|domain| super::bubble::scalar_padding(domain.resolve().ok()?.as_ref()))
    } else {
        None
    };
    let result = build(
        subject,
        dimensions,
        axes,
        &mut Vec::with_capacity(dimensions.len()),
        padding.as_ref(),
    )?;
    // Without cells a literal cannot tell a missing Boolean from a
    // missing integer, or recover labels beyond the first empty axis.
    if empty {
        let retained = dimensions
            .iter()
            .zip(axes)
            .filter(|(index, _)| index.is_none())
            .map(|(_, axis)| DomainPtr::from(axis.clone()))
            .collect();
        return Some(Expr::DomainAnnotation(
            Metadata::new(),
            Moo::new(result),
            Domain::matrix(cell()?, retained),
        ));
    }
    Some(result)
}

/// Resolve a slice of a matrix literal into the sub-matrix it names.
/// `[[1,2],[3,4]][..,2] ~~> [2,4]`.
#[register_rule("Base", 5000, [SafeSlice])]
fn slice_matrix_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeSlice(_, subject, dimensions) = expr else {
        return Err(RuleNotApplicable);
    };
    // References are sliced by their representation's own rules, which know where the entries
    // actually live.
    if !subject.is_matrix_literal() {
        return Err(RuleNotApplicable);
    }

    conjure_cp::ast::matrix::slice_literal(subject.as_ref(), dimensions)
        .or_else(|| {
            // A constant selector can still cross a folded row inside a
            // decision-valued literal. Full cell lookups handle both forms.
            let axes = conjure_cp::ast::matrix::bound_index_domains_of_expr(subject)?;
            expand_slice(subject, dimensions, &axes)
        })
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// `m[i,..,..][j,k] ~~> m[i,j,k]`, also when the slice has a name.
/// Wait for the bounds checks on both operations and give the literal
/// slice rules the first chance to supply padding for an empty axis.
#[register_rule("Base", 4999, [SafeIndex])]
fn indexed_matrix_slice(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };
    subject
        .with_resolved(|body| {
            let Expr::SafeSlice(_, matrix, dimensions) = body else {
                return None;
            };
            if matrix.is_matrix_literal()
                || dimensions.iter().filter(|axis| axis.is_none()).count() != indices.len()
            {
                return None;
            }
            let mut supplied = indices.iter();
            let coords = dimensions
                .iter()
                .map(|axis| axis.as_ref().or_else(|| supplied.next()).cloned())
                .collect::<Option<Vec<_>>>()?;
            Some(RuleEffect::pure(Expr::SafeIndex(
                Metadata::new(),
                matrix.clone(),
                coords,
            )))
        })
        .flatten()
        .ok_or(RuleNotApplicable)
}

/// Shift a variable index into a matrix literal whose index domain does not start at one.
///
/// Backends index a literal by position: Minion's `element` and Z3's arrays both count from where
/// the list starts. A variable index into `matrix indexed by [int(2..4)]` therefore has to be
/// moved to a one-based position first. A constant index needs none of this -- it is resolved
/// outright by the rules above.
#[register_rule("Base", 5000, [SafeIndex])]
fn shift_matrix_literal_index(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };
    if indices.is_empty() || indices.iter().all(|index| eval_constant(index).is_some()) {
        return Err(RuleNotApplicable);
    }

    // Each dimension's index domain lives on the literal at that depth.
    let mut lows = Vec::with_capacity(indices.len());
    let mut cursor = subject.as_ref();
    for _ in 0..indices.len() {
        let Expr::AbstractLiteral(_, AbstractLiteral::Matrix(elements, index_domain)) = cursor
        else {
            return Err(RuleNotApplicable);
        };
        lows.push(contiguous_low(index_domain).ok_or(RuleNotApplicable)?);
        cursor = elements.first().ok_or(RuleNotApplicable)?;
    }

    if lows.iter().all(|low| *low == 1) {
        return Err(RuleNotApplicable);
    }

    let shifted = indices
        .iter()
        .zip(lows.iter())
        .map(|(index, low)| {
            if *low == 1 {
                index.clone()
            } else {
                let offset = 1 - low;
                essence_expr!(&index + &offset)
            }
        })
        .collect();

    Ok(RuleEffect::pure(Expr::SafeIndex(
        Metadata::new(),
        Moo::new(to_implied_indices(subject.as_ref(), indices.len())),
        shifted,
    )))
}

/// The first value of an index domain, when its values run consecutively from there.
///
/// A gappy domain has no shift that turns a value into a position, so those are left alone.
fn contiguous_low(index_domain: &DomainPtr) -> Option<i32> {
    let ground = index_domain.resolve().ok()?;
    let mut values = ground.values().ok()?.map(|value| match value {
        Literal::Int(value) => Some(value),
        _ => None,
    });

    let first = values.next()??;
    let mut previous = first;
    for value in values {
        let value = value?;
        if value != previous + 1 {
            return None;
        }
        previous = value;
    }
    Some(first)
}

/// Restate a matrix literal's outer `depth` dimensions as plain one-based lists.
fn to_implied_indices(subject: &Expr, depth: usize) -> Expr {
    if depth == 0 {
        return subject.clone();
    }
    let Expr::AbstractLiteral(_, AbstractLiteral::Matrix(elements, _)) = subject else {
        return subject.clone();
    };
    let elements = elements
        .iter()
        .map(|element| to_implied_indices(element, depth - 1))
        .collect::<Vec<_>>();
    into_matrix_expr!(elements)
}
