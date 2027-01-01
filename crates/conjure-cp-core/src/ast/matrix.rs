//! Utility functions for working with matrices.
mod symbolic;

use std::collections::VecDeque;

use crate::ast::literals::AbstractLiteralValue;
use crate::ast::{
    AbstractLiteral, Atom, DomainOpError, DomainPtr, Expression as Expr, GroundDomain, Literal,
    Metadata, Moo, Range,
};
use crate::bug;
use crate::utils::MatrixShape;

use itertools::{Itertools, izip};
use uniplate::Biplate;

// ======================================================
// = "Shape" operations for matrices and matrix domains =
// ======================================================

/// The same length check applies to literal entries and pattern positions.
pub(super) fn validate_length(axis: &DomainPtr, count: usize) -> anyhow::Result<()> {
    if let Ok(domain) = axis.resolve()
        && let Ok(length) = domain.length()
        && length != count as u64
    {
        anyhow::bail!(
            "matrix literal has {count} entries but index domain {axis} has {length} values"
        );
    }
    Ok(())
}

/// Check the number of entries and the common index domains of any rows.
/// Repeat after parameter binding for axes that are not yet known.
pub fn validate_literal(axis: &DomainPtr, entries: &[Expr]) -> anyhow::Result<()> {
    let count = entries.len();
    validate_length(axis, count)?;
    if count > 1 {
        let mut rows = entries.iter().filter_map(known_row_axes);
        if let Some(first) = rows.next()
            && rows.any(|other| !same_index_domains(&first, &other))
        {
            anyhow::bail!("matrix rows have different index domains");
        }
    }
    Ok(())
}

/// Read labels without assuming the enclosing matrix is already rectangular.
fn known_row_axes(entry: &Expr) -> Option<Vec<Moo<GroundDomain>>> {
    // Arithmetic argument lists are matrices too. Asking about their
    // shape must not open a scalar call such as solve(M,count) in n+1.
    entry.with_value_lettings(|row| match row {
        Expr::LettingApplication(_, call)
            if matches!(
                call.result_type,
                super::ReturnType::Matrix(_) | super::ReturnType::Unknown
            ) =>
        {
            known_row_axes(&call.expand_value())
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(entries, axis)) => {
            let mut axes = vec![bound_index_domain_from_length(
                axis.resolve().ok()?,
                entries.len(),
            )];
            if let Some(first) = entries.first()
                && matches!(first.try_return_type()?, crate::ast::ReturnType::Matrix(_))
            {
                axes.extend(known_row_axes(first)?);
            }
            Some(axes)
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(row @ AbstractLiteral::Matrix(..))),
        ) => literal_index_domains(row),
        Expr::Atomic(_, Atom::Reference(_))
        | Expr::UnsafeIndex(..)
        | Expr::SafeIndex(..)
        | Expr::Image(..)
        | Expr::RecordField(..)
        | Expr::UnsafeSlice(..)
        | Expr::SafeSlice(..)
        | Expr::Flatten(..)
        | Expr::DomainAnnotation(..) => {
            let (_, axes) = row.domain_of()?.as_matrix()?;
            axes.iter()
                .map(|axis| {
                    let ground = axis.resolve().ok()?;
                    ground.length().ok()?;
                    Some(ground)
                })
                .collect()
        }
        _ => None,
    })?
}

/// Before rewriting, verify the labels of generated rows under their actual bindings.
/// Decisions may affect the shape if the same labels are retained in every row.
pub(crate) fn validate_generated_rows(matrix: &Expr) -> anyhow::Result<()> {
    use super::ReturnType;
    let needs_check = match matrix {
        Expr::Comprehension(_, comp) if comp.kind.is_matrix() => {
            matches!(
                comp.return_expression.try_return_type(),
                Some(ReturnType::Matrix(_))
            )
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(rows, _)) => rows
            .iter()
            .any(|row| matches!(row.try_return_type(), Some(ReturnType::Matrix(_)))),
        _ => false,
    };
    if needs_check && generated_shape(matrix, true).is_none() && !symbolic::uniform(matrix) {
        anyhow::bail!(
            "Cannot establish common index domains for matrix rows. Use nested sequences if the rows can have different lengths."
        );
    }
    if let Expr::Comprehension(_, comp) = matrix {
        validate_nested_rows(comp)?;
    }
    Ok(())
}

/// A comprehension is a leaf of expression traversal. Check matrices inside
/// its sources, local lettings, guards and result before folding can hide them.
fn validate_nested_rows(comp: &super::comprehension::Comprehension) -> anyhow::Result<()> {
    use super::comprehension::ComprehensionQualifier as Qualifier;
    let check = |position: usize, expr: &Expr| -> anyhow::Result<()> {
        let validate = || {
            let mut result = Ok(());
            expr.any_expression(|node| {
                result = validate_generated_rows(node);
                result.is_err()
            });
            result
        };
        let Err(error) = validate() else {
            return Ok(());
        };
        // A nested domain can depend on an earlier generator. Retry with
        // the bindings in scope at this position, including possible rows.
        if position > 0 {
            let mut prefix = comp.clone();
            prefix.qualifiers.truncate(position);
            if super::eval::visit_comprehension_bindings(&prefix, 0, true, &mut |_| validate().ok())
                .is_some()
            {
                return Ok(());
            }
        }
        Err(error)
    };
    for (position, qualifier) in comp.qualifiers.iter().enumerate() {
        match qualifier {
            Qualifier::Generator { .. } => {}
            Qualifier::ExpressionGenerator { ptr } => {
                if let Some(source) = ptr.as_quantified_expr() {
                    check(position, &source)?;
                }
            }
            Qualifier::Letting { ptr } => {
                if let Some(value) = ptr.as_value_letting() {
                    check(position, &value)?;
                }
            }
            Qualifier::Condition(condition) => check(position, condition)?,
        }
    }
    check(comp.qualifiers.len(), &comp.return_expression)
}

/// Obtain a row's labels even if an outer guard discarded every binding.
/// Only use a generated shape when it accounts for every axis of the row.
pub fn generated_row_axes(row: &Expr) -> Option<Vec<Moo<GroundDomain>>> {
    bound_index_domains_of_expr(row).or_else(|| {
        let (_, expected) = row.domain_of()?.as_matrix()?;
        let axes = generated_shape(row, false)?;
        (axes.len() == expected.len()).then_some(axes)
    })
}

/// Recover the column labels of a comprehension that produced no rows.
/// Its body can still determine the width independently of the outer binding.
pub fn empty_comprehension_domain(comp: &super::comprehension::Comprehension) -> Option<DomainPtr> {
    let domain = comp.domain_of()?;
    let (cell, mut axes) = domain.as_matrix()?;
    if axes.len() > 1
        && axes[1..]
            .iter()
            .any(|axis| axis.resolve().is_ok_and(|axis| axis.length().is_err()))
        && let Some(inner) = generated_row_axes(&comp.return_expression)
    {
        axes.truncate(1);
        axes.extend(inner.into_iter().map(DomainPtr::from));
    }
    *axes.first_mut()? = super::Domain::int_ground(vec![]);
    Some(super::Domain::matrix(cell, axes))
}

/// Count retained entries without evaluating their values. Compare the whole
/// shape of each row, including axes after the first one.
fn generated_shape(matrix: &Expr, outer: bool) -> Option<Vec<Moo<GroundDomain>>> {
    use super::ReturnType;
    matrix.with_resolved(|body| {
        let mut common: Option<Vec<Moo<GroundDomain>>> = None;
        let mut check = |row: &Expr| {
            if matches!(row.try_return_type()?, ReturnType::Matrix(_)) {
                let axes = generated_shape(row, false)?;
                if let Some(previous) = &common {
                    if !same_index_domains(previous, &axes) {
                        return None;
                    }
                } else {
                    common = Some(axes);
                }
            }
            Some(())
        };
        let first = match body {
            Expr::Comprehension(_, comp) if comp.kind.is_matrix() => {
                use super::comprehension::ComprehensionQualifier as Q;
                // If the row shape is independent of its binding, we can
                // iterate a decision matrix without knowing the cell values.
                // Only the outermost check may count rows a guard can discard.
                let count = if let Some((0, _, axes)) = comp
                    .matching_generators(|source| match source {
                        // Copying a filtered matrix preserves the width of its rows.
                        // Within another row we still need its exact length.
                        Expr::Comprehension(_, source_comp) if source_comp.kind.is_matrix() => {
                            generated_shape(source, outer)
                        }
                        _ => known_row_axes(source),
                    })
                    .next()
                    && comp.qualifiers[1..].iter().all(|q| match q {
                        Q::Letting { .. } => true,
                        Q::Condition(_) => outer,
                        _ => false,
                    })
                    && check(&comp.return_expression).is_some()
                {
                    i32::try_from(axes.first()?.length().ok()?).ok()?
                } else {
                    let mut count = 0i32;
                    super::eval::visit_comprehension_bindings(comp, 0, outer, &mut |row| {
                        count = count.checked_add(1)?;
                        check(row)
                    })?;
                    count
                };
                Moo::new(GroundDomain::Int(vec![Range::Bounded(1, count)], None))
            }
            Expr::AbstractLiteral(_, AbstractLiteral::Matrix(rows, axis)) => {
                for row in rows {
                    check(row)?;
                }
                bound_index_domain_from_length(axis.resolve().ok()?, rows.len())
            }
            Expr::UnsafeSlice(_, source, selectors) => {
                return sliced_axes(generated_shape(source, false)?, selectors);
            }
            // A row chosen by a decision can still have fixed labels. Use
            // the same check as for two rows written next to each other.
            Expr::IfThenElse(_, condition, yes, no) => {
                if let Some(Literal::Bool(take_yes)) = super::eval_constant(condition) {
                    return generated_shape(if take_yes { yes } else { no }, false);
                }
                check(yes)?;
                check(no)?;
                return common;
            }
            Expr::Match(_, value, arms) => {
                // Substitute the bindings before inspecting a row that
                // depends on the payload of a particular alternative.
                return generated_shape(&super::matching::lower(value, arms)?, false);
            }
            Expr::Bubble(_, source, _)
            | Expr::TypeAnnotation(_, source, _)
            | Expr::DomainAnnotation(_, source, _) => {
                return generated_shape(source, false);
            }
            Expr::Flatten(_, None, source) => {
                let axes = generated_shape(source, false)?;
                let size = axes
                    .iter()
                    .try_fold(1_u64, |n, axis| n.checked_mul(axis.length().ok()?))?;
                return Some(vec![Moo::new(GroundDomain::Int(
                    vec![Range::Bounded(1, i32::try_from(size).ok()?)],
                    None,
                ))]);
            }
            _ => return known_row_axes(body),
        };
        let mut axes = vec![first];
        axes.extend(common.unwrap_or_default());
        Some(axes)
    })?
}

/// Check positions as soon as the mappings and the input width are known.
/// As with dense tables, either can be supplied by a parameter.
pub fn validate_short_table(inputs: &Expr, rows: &Expr) -> anyhow::Result<()> {
    let width = table_row_width(inputs);
    let check = |row: &Expr| -> anyhow::Result<()> {
        let Some(mappings) = super::eval::function_mappings(row) else {
            return Ok(());
        };
        for (key, _) in mappings {
            if let Some(Literal::Int(i)) = super::eval_constant(&key) {
                if i < 1 {
                    anyhow::bail!("shortTable positions start at 1, got {i}");
                }
                if let Some(n) = width
                    && i as u64 > n
                {
                    anyhow::bail!("shortTable position {i} exceeds the input width {n}");
                }
            }
        }
        Ok(())
    };
    rows.with_resolved(|body| match body {
        Expr::AbstractLiteral(_, AbstractLiteral::Set(entries)) => {
            entries.iter().try_for_each(check)
        }
        Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(entries)))) => {
            entries
                .iter()
                .try_for_each(|row| check(&Expr::from(row.clone())))
        }
        _ => Ok(()),
    })
    .unwrap_or(Ok(()))
}

/// Check dense table widths before a redundant constraint can be simplified away.
/// A parameter may supply either the rows themselves or an axis bound.
pub fn validate_table_width(inputs: &Expr, rows: &Expr) -> anyhow::Result<()> {
    let Some(width) = table_row_width(inputs) else {
        return Ok(());
    };
    let check = |n: u64| {
        if n != width {
            anyhow::bail!("Expected {width} entries per table row, got {n}");
        }
        Ok(())
    };
    rows.with_resolved(|body| {
        match body {
            Expr::AbstractLiteral(
                _,
                AbstractLiteral::Matrix(entries, _) | AbstractLiteral::Set(entries),
            ) => {
                for row in entries {
                    if let Some(n) = table_row_width(row) {
                        check(n)?;
                    }
                }
            }
            Expr::Atomic(
                _,
                Atom::Literal(Literal::AbstractLiteral(
                    AbstractLiteral::Matrix(entries, _) | AbstractLiteral::Set(entries),
                )),
            ) => {
                for row in entries {
                    if let Literal::AbstractLiteral(
                        AbstractLiteral::Matrix(cells, _) | AbstractLiteral::Sequence(cells),
                    ) = row
                    {
                        check(cells.len() as u64)?;
                    }
                }
            }
            Expr::Atomic(_, Atom::Reference(_)) => {
                if let Some(n) = matrix_axis_length(body, 1) {
                    check(n)?;
                }
            }
            _ => {}
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
}

/// Count the labels on an axis only when its bounds are known.
fn matrix_axis_length(expr: &Expr, axis: usize) -> Option<u64> {
    let (_, axes) = expr.domain_of()?.as_matrix()?;
    axes.get(axis)?.resolve().ok()?.length().ok()
}

/// Read the width through aliases without evaluating decision-valued cells.
fn table_row_width(row: &Expr) -> Option<u64> {
    row.with_resolved(|body| match body {
        Expr::AbstractLiteral(
            _,
            AbstractLiteral::Sequence(entries) | AbstractLiteral::Matrix(entries, _),
        ) => Some(entries.len() as u64),
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(
                AbstractLiteral::Sequence(entries) | AbstractLiteral::Matrix(entries, _),
            )),
        ) => Some(entries.len() as u64),
        Expr::Atomic(_, Atom::Reference(_)) => matrix_axis_length(body, 0),
        _ => None,
    })?
}

/// Given an [AbstractLiteral::Matrix], get its [MatrixShape]
pub fn shape_of<T: MatrixValue>(matrix: &AbstractLiteral<T>) -> Option<MatrixShape<T::Dom>> {
    // put the dimensions in correct order
    let mut res = shape_of_inner(matrix)?;
    res.strides.reverse();
    res.dims.reverse();
    res.idx_doms.reverse();
    Some(res)
}

/// Collect dimensions from the innermost row outwards.
fn shape_of_inner<T: MatrixValue>(matrix: &AbstractLiteral<T>) -> Option<MatrixShape<T::Dom>> {
    let AbstractLiteral::Matrix(elems, dom) = matrix else {
        return None;
    };

    let sz = elems.len();
    if sz == 0 {
        return Some(MatrixShape {
            size: 0,
            strides: vec![0],
            dims: vec![0],
            idx_doms: vec![dom.clone()],
        });
    };

    // The same labels can be written with open or finite ranges. The
    // literal check compares their labels. Only the dimensions matter here.
    let fst = elems[0].nested_shape();
    for elem in elems.iter().skip(1) {
        debug_assert_eq!(
            fst.as_ref().map(|shape| &shape.dims),
            elem.nested_shape().as_ref().map(|shape| &shape.dims),
            "Expected matrix rows to have the same dimensions"
        );
    }

    Some(match fst {
        // if child shape is None, we have reached the last dimension
        None => MatrixShape {
            size: sz,
            strides: vec![1],
            dims: vec![sz],
            idx_doms: vec![dom.clone()],
        },
        // accumulate the next dimension
        Some(mut res) => {
            res.strides.push(res.size);
            res.dims.push(sz);
            res.idx_doms.push(dom.clone());
            res.size = if res.size == 0 { sz } else { sz * res.size };
            res
        }
    })
}

/// If this is a matrix expression (as defined by [Expr::unwrap_matrix_unchecked]),
/// get its [MatrixShape]. See also: [shape_of].
pub fn shape_of_matrix_expr(expr: &Expr) -> Option<MatrixShape<DomainPtr>> {
    match expr {
        Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(lit))) => {
            Some(shape_of(lit)?.into())
        }
        Expr::AbstractLiteral(_, lit) => shape_of(lit),
        _ => None,
    }
}

/// Same as [shape_of] but for a ground matrix domain
pub fn shape_of_dom(
    matrix_dom_gd: &GroundDomain,
) -> Result<MatrixShape<Moo<GroundDomain>>, DomainOpError> {
    let GroundDomain::Matrix(_, idx_doms, _) = matrix_dom_gd else {
        return Err(DomainOpError::WrongType);
    };

    let len = idx_doms.len();
    let mut strides = VecDeque::with_capacity(len);
    let mut dimensions = VecDeque::with_capacity(len);

    let mut size: usize = 1;
    for gd in idx_doms.iter().rev() {
        let gd_sz = gd.len_usize()?;
        strides.push_front(size);
        dimensions.push_front(gd_sz);
        size = size.checked_mul(gd_sz).ok_or(DomainOpError::TooLarge)?;
    }

    Ok(MatrixShape {
        size,
        dims: dimensions.into(),
        strides: strides.into(),
        idx_doms: idx_doms.clone(),
    })
}

// ================================
// = Matrix flattening operations =
// ================================

/// Merge the first `n+1` axes in row-major order, retaining all later labels.
///
/// # Panics
///
/// Panics if a nonempty prefix runs out of matrix dimensions.
pub fn partial_flatten<T: MatrixValue>(n: usize, matrix: AbstractLiteral<T>) -> AbstractLiteral<T> {
    try_partial_flatten(n, matrix).unwrap_or_else(|| bug!("Invalid matrix flatten depth"))
}

/// Remove one level of nesting per step. Keeping the unmerged rows intact
/// preserves their labels and distinguishes empty rows from no rows.
pub(super) fn try_partial_flatten<T: MatrixValue>(
    n: usize,
    matrix: AbstractLiteral<T>,
) -> Option<AbstractLiteral<T>> {
    if n == 0 {
        return Some(matrix);
    }
    let AbstractLiteral::Matrix(mut rows, _) = matrix else {
        return None;
    };
    for _ in 0..n {
        if rows.is_empty() {
            break;
        }
        let mut merged = Vec::new();
        for row in rows {
            let AbstractLiteral::Matrix(cells, _) = row.into_nested_matrix().ok()? else {
                return None;
            };
            merged.extend(cells);
        }
        rows = merged;
    }
    Some(AbstractLiteral::matrix_implied_indices(rows))
}

/// Look up one cell without cloning the matrix or enumerating its Cartesian product.
/// For sparse and non-integer axes only the labels of that axis need to be visited.
pub fn literal_cell<'a>(mut value: &'a Literal, indices: &[Literal]) -> Option<&'a Literal> {
    for index in indices {
        let Literal::AbstractLiteral(AbstractLiteral::Matrix(cells, axis)) = value else {
            return None;
        };
        let position = match (axis.as_ref(), index) {
            (GroundDomain::Int(ranges, _), Literal::Int(i))
                if let [range] = ranges.as_slice()
                    && let Some(low) = range.low() =>
            {
                if range.high().is_some_and(|high| i > high) {
                    return None;
                }
                usize::try_from(i.checked_sub(*low)?).ok()?
            }
            _ => bound_index_domain_from_length(axis.clone(), cells.len())
                .values()
                .ok()?
                .position(|label| label.essence_eq(index))?,
        };
        value = cells.get(position)?;
    }
    Some(value)
}

/// Get the realised index labels in each dimension of a literal matrix.
pub fn literal_index_domains(matrix: &AbstractLiteral<Literal>) -> Option<Vec<Moo<GroundDomain>>> {
    let mut axes = Vec::new();
    let mut row = matrix;
    while let AbstractLiteral::Matrix(entries, axis) = row {
        axes.push(bound_index_domain_from_length(axis.clone(), entries.len()));
        let Some(Literal::AbstractLiteral(inner)) = entries.first() else {
            break;
        };
        row = inner;
    }
    (!axes.is_empty()).then_some(axes)
}

/// Flattens a multi-dimensional matrix into a one-dimensional slice of its elements.
/// The elements are returned in row-major ordering (see [`enumerate_indices`]).
/// The elements are borrowed; To consume the matrix and return owned values, see [flatten_owned].
///
/// # Panics
/// + If the number or type of elements in each dimension is inconsistent.
/// + If `matrix` is not a matrix.
pub fn flatten<T: MatrixValue>(matrix: &AbstractLiteral<T>) -> impl Iterator<Item = &T> {
    let AbstractLiteral::Matrix(elems, _) = matrix else {
        bug!("expected a matrix");
    };
    flatten_inner(elems)
}

#[inline]
fn flatten_inner<'a, T: MatrixValue>(elems: &'a [T]) -> impl Iterator<Item = &'a T> {
    elems.iter().flat_map(|elem| {
        if let Some(m) = elem.as_nested_matrix() {
            Box::new(flatten(m)) as Box<dyn Iterator<Item = &'a T>>
        } else {
            Box::new(std::iter::once(elem)) as Box<dyn Iterator<Item = &'a T>>
        }
    })
}

/// Consumes a multi-dimensional matrix and returns a one-dimensional slice of its elements.
/// The elements are returned in row-major ordering (see [`enumerate_indices`]).
///
/// # Panics
/// + If the number or type of elements in each dimension is inconsistent.
/// + If `matrix` is not a matrix.
pub fn flatten_owned<T: MatrixValue>(matrix: AbstractLiteral<T>) -> impl Iterator<Item = T> {
    let AbstractLiteral::Matrix(elems, _) = matrix else {
        bug!("expected a matrix");
    };
    flatten_owned_inner(elems)
}

#[inline]
fn flatten_owned_inner<T: MatrixValue>(elems: Vec<T>) -> impl Iterator<Item = T> {
    elems
        .into_iter()
        .flat_map(|elem| match elem.into_nested_matrix() {
            Ok(m) => Box::new(flatten_owned(m)) as Box<dyn Iterator<Item = T>>,
            Err(leaf) => Box::new(std::iter::once(leaf)) as Box<dyn Iterator<Item = T>>,
        })
}

// ====================================
// = Matrix "unflattening" operations =
// ====================================

/// Rebuild a row-major matrix with its original index domains, including empty axes.
pub fn unflatten_matrix<T: MatrixValue>(
    elems: &[T],
    index_domains: &[T::Dom],
    strides: &[usize],
) -> T {
    let dom = index_domains.first().expect("no index domains").clone();
    let stride = *strides.first().expect("no strides");

    if index_domains.len() == 1 {
        return T::from(AbstractLiteral::Matrix(Vec::from(elems), dom));
    }

    let inner = |row: &[T]| unflatten_matrix(row, &index_domains[1..], &strides[1..]);
    let rows = if stride == 0 {
        // Empty rows have no flat elements to count. Their index domain gives the row count.
        let domain: DomainPtr = dom.clone().into();
        let len = domain
            .resolve()
            .and_then(|domain| domain.len_usize())
            .unwrap_or_else(|error| bug!("Cannot reconstruct an empty matrix axis: {error}"));
        if len == 0 {
            vec![]
        } else {
            vec![inner(&[]); len]
        }
    } else {
        elems.chunks(stride).map(inner).collect()
    };
    T::from(AbstractLiteral::Matrix(rows, dom))
}

/// Same transformation as [unflatten_matrix], but all index domains become `int(1..)`
pub fn unflatten_list<T: MatrixValue>(elems: &[T], strides: &[usize]) -> T {
    let stride = *strides.first().expect("no strides");
    if strides.len() == 1 {
        return AbstractLiteral::matrix_implied_indices(Vec::from(elems)).into();
    }

    let mut inners = Vec::<T>::with_capacity(stride);
    let mut i_start: usize = 0;
    while i_start < elems.len() {
        let next = i_start + stride;
        let elem = unflatten_list(&elems[i_start..next], &strides[1..]);
        inners.push(elem);
        i_start = next;
    }
    AbstractLiteral::matrix_implied_indices(inners).into()
}

// =============================
// = Matrix indexing utilities =
// =============================

/// Gets the index domains for a matrix literal.
///
/// # Panics
///
/// + If `matrix` is not a matrix.
///
/// + If the number or type of elements in each dimension is inconsistent.
#[inline]
pub fn index_domains<T: MatrixValue>(matrix: &AbstractLiteral<T>) -> Vec<T::Dom> {
    shape_of(matrix)
        .unwrap_or_else(|| bug!("Expected matrix, got: {matrix}"))
        .idx_doms
}

/// Gets the index domains for a matrix expression and resolves them
pub fn resolved_index_domains(
    matrix: &AbstractLiteral<Expr>,
) -> Result<Vec<Moo<GroundDomain>>, DomainOpError> {
    index_domains(matrix)
        .into_iter()
        .map(|d| d.resolve())
        .try_collect()
}

/// For some index domains, returns a list containing each of the possible indices.
///
/// Indices are traversed in row-major ordering.
///
/// This is an O(n^dim) operation, where dim is the number of dimensions in the matrix.
///
/// # Panics
///
/// + If any of the index domains are not finite or enumerable with [`Domain::values`].
///
/// # Example
///
/// ```
/// use std::collections::HashSet;
/// use conjure_cp_core::ast::{GroundDomain,Moo,Range,Literal,matrix};
/// let index_domains = vec![Moo::new(GroundDomain::Bool),Moo::new(GroundDomain::Int(vec![Range::Bounded(1,2)], None))];
///
/// let expected_indices = HashSet::from([
///   vec![Literal::Bool(false),Literal::Int(1)],
///   vec![Literal::Bool(false),Literal::Int(2)],
///   vec![Literal::Bool(true),Literal::Int(1)],
///   vec![Literal::Bool(true),Literal::Int(2)]
///   ]);
///
/// let actual_indices: HashSet<_> = matrix::enumerate_indices(index_domains).collect();
///
/// assert_eq!(actual_indices, expected_indices);
/// ```
pub fn try_enumerate_indices(
    index_domains: Vec<Moo<GroundDomain>>,
) -> Result<impl Iterator<Item = Vec<Literal>>, DomainOpError> {
    let domains = index_domains
        .into_iter()
        .map(|x| x.values().map(|values| values.collect_vec()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(domains.into_iter().multi_cartesian_product())
}

/// For some index domains, returns a list containing each of the possible indices.
///
/// See [`try_enumerate_indices`] for the fallible variant.
#[inline]
pub fn enumerate_indices(
    index_domains: Vec<Moo<GroundDomain>>,
) -> impl Iterator<Item = Vec<Literal>> {
    try_enumerate_indices(index_domains).expect("index domain should be enumerable with .values()")
}

/// Returns the number of possible elements indexable by the given index domains.
///
/// In short, returns the product of the sizes of the given indices.
pub fn num_elements(index_domains: &[Moo<GroundDomain>]) -> Result<u64, DomainOpError> {
    let idx_dom_lengths = index_domains
        .iter()
        .map(|d| d.length())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(idx_dom_lengths.iter().product())
}

/// Flattens a multi-dimensional matrix literal into an iterator over (indices,element).
///
/// # Panics
///
///   + If the number or type of elements in each dimension is inconsistent.
///
///   + If `matrix` is not a matrix.
///
///   + If any dimensions in the matrix are not finite or enumerable with [`Domain::values`].
pub fn flatten_enumerate(
    matrix: AbstractLiteral<Literal>,
) -> impl Iterator<Item = (Vec<Literal>, Literal)> {
    let index_domains =
        literal_index_domains(&matrix).unwrap_or_else(|| bug!("Expected matrix, got: {matrix}"));
    izip!(enumerate_indices(index_domains), flatten_owned(matrix))
}

/// See [`enumerate_indices`]. This function zips the two given lists of index domains, performs a
/// union on each pair, and returns an enumerating iterator over the new list of domains.
pub fn enumerate_index_union_indices(
    a_domains: &[Moo<GroundDomain>],
    b_domains: &[Moo<GroundDomain>],
) -> Result<impl Iterator<Item = Vec<Literal>>, DomainOpError> {
    if a_domains.len() != b_domains.len() {
        return Err(DomainOpError::WrongType);
    }
    let idx_domains: Result<Vec<_>, _> = a_domains
        .iter()
        .zip(b_domains.iter())
        .map(|(a, b)| a.union(b))
        .collect();
    let idx_domains = idx_domains?.into_iter().map(Moo::new).collect();

    try_enumerate_indices(idx_domains)
}

/// Convert a one-based position in `flatten(m)` to the original index labels.
/// Divide from the innermost axis outwards so the product of the lengths
/// never needs to fit in a machine integer.
pub fn flat_index_to_full_index(
    index_domains: &[Moo<GroundDomain>],
    index: i32,
) -> Option<Vec<Literal>> {
    let mut remaining = u64::try_from(index).ok()?.checked_sub(1)?;
    let mut labels = Vec::with_capacity(index_domains.len());
    for domain in index_domains.iter().rev() {
        let len = domain.length().ok()?;
        let position = usize::try_from(remaining.checked_rem(len)?).ok()?;
        remaining /= len;
        labels.push(domain.values().ok()?.nth(position)?);
    }
    labels.reverse();
    (remaining == 0).then_some(labels)
}

/// Gets concrete index domains for a matrix expression.
///
/// For matrix literals, right-unbounded integer index domains like `int(1..)` are bounded using
/// the literal's realised size in that dimension. For non-literals, this falls back to the
/// expression's resolved domain.
pub fn bound_index_domains_of_expr(expr: &Expr) -> Option<Vec<Moo<GroundDomain>>> {
    expr.with_resolved(bound_index_domains_of_value)?
}

/// Rewriting a named comprehension can expose a list with an implied
/// upper bound, possibly inside a definedness guard. Neither the alias
/// nor the guard changes the labels of the list.
fn bound_index_domains_of_value(expr: &Expr) -> Option<Vec<Moo<GroundDomain>>> {
    if let Expr::Bubble(_, value, _) = expr {
        return bound_index_domains_of_expr(value);
    }
    let dom = expr.domain_of().and_then(|dom| dom.resolve().ok())?;
    let GroundDomain::Matrix(_, index_domains, _) = dom.as_ref() else {
        return None;
    };

    // A literal may contain a row expression with no literal children.
    // A generator over a column may be visited before a named row expands.
    // Use the same proof of its width as the rectangularity check.
    if expr.is_matrix_literal()
        && let Some(axes) = known_row_axes(expr).or_else(|| generated_shape(expr, false))
        && axes.len() == index_domains.len()
    {
        return Some(axes);
    }
    // Folding an empty comprehension can leave the provisional int(1..)
    // on its annotation. The literal fixes the row count. The annotation
    // still supplies the labels on the remaining axes.
    if expr.is_empty_matrix_literal()
        && let [first, rest @ ..] = index_domains.as_slice()
        && first.length().is_err()
        && rest.iter().all(|axis| axis.length().is_ok())
    {
        let mut axes = index_domains.clone();
        axes[0] = bound_index_domain_from_length(first.clone(), 0);
        return Some(axes);
    }
    // A slice can inherit an open list axis from a generated row.
    // Recover its actual labels once the row has expanded.
    if index_domains.iter().any(|axis| axis.length().is_err()) {
        match expr {
            // A generator binds one row. The expanded source can supply
            // the row's actual labels even when its inferred axis is open.
            Expr::Atomic(_, Atom::Reference(reference)) => {
                let source = reference.ptr().as_quantified_expr()?;
                let mut axes = bound_index_domains_of_expr(&source)
                    .or_else(|| generated_shape(&source, true))?;
                if axes.len() != index_domains.len() + 1 {
                    return None;
                }
                axes.remove(0);
                return Some(axes);
            }
            Expr::SafeSlice(_, source, selectors) => {
                return retained_domains(bound_index_domains_of_expr(source)?, selectors);
            }
            Expr::UnsafeSlice(_, source, selectors) => {
                return sliced_axes(bound_index_domains_of_expr(source)?, selectors);
            }
            _ => return None,
        }
    }
    Some(index_domains.clone())
}

/// Compare the labels of every realised axis, as for nested matrix literals.
/// An empty axis has no rows in which to observe any subsequent labels.
pub fn same_index_domains(lhs: &[Moo<GroundDomain>], rhs: &[Moo<GroundDomain>]) -> bool {
    for (a, b) in lhs.iter().zip(rhs) {
        if !super::literals::matrix_index::compare(a, b).is_eq() {
            return false;
        }
        if a.length() == Ok(0) {
            return true;
        }
    }
    lhs.len() == rhs.len()
}

/// Keep each open axis with its original labels restricted by the slice.
fn sliced_axes(
    axes: Vec<Moo<GroundDomain>>,
    selectors: &[super::SliceIndex],
) -> Option<Vec<Moo<GroundDomain>>> {
    if axes.len() != selectors.len() {
        return None;
    }
    selectors
        .iter()
        .zip(axes)
        .filter(|(selector, _)| selector.index().is_none())
        .map(|(selector, axis)| selector.restrict(&axis))
        .collect()
}

/// Select the index domains retained by the open dimensions of a slice.
pub(super) fn retained_domains<T>(domains: Vec<T>, indices: &[Option<Expr>]) -> Option<Vec<T>> {
    (domains.len() == indices.len()).then(|| {
        domains
            .into_iter()
            .zip(indices)
            .filter_map(|(domain, index)| index.is_none().then_some(domain))
            .collect()
    })
}

/// Filter a constant slice by its retained labels, without renumbering them.
pub(super) fn restrict_literal(
    value: &Literal,
    selectors: &[&super::SliceIndex],
) -> Option<Literal> {
    let Some((selector, rest)) = selectors.split_first() else {
        return Some(value.clone());
    };
    let AbstractLiteral::Matrix(entries, domain) = value.as_nested_matrix()? else {
        return None;
    };
    let axis = bound_index_domain_from_length(domain.clone(), entries.len());
    let restricted = selector.restrict(&axis)?;
    let mut kept = Vec::new();
    for (label, entry) in axis.values().ok()?.zip(entries) {
        if restricted.contains(&label).ok()? {
            kept.push(restrict_literal(entry, rest)?);
        }
    }
    Some(AbstractLiteral::Matrix(kept, restricted).into())
}

/// Slice a matrix literal at constant indices, keeping the domain of each open axis.
pub fn slice_literal<T: MatrixValue>(subject: &T, indices: &[Option<Expr>]) -> Option<T> {
    let indices = indices
        .iter()
        .map(|index| match index {
            Some(index) => super::eval_constant(index).map(Some),
            None => Some(None),
        })
        .collect::<Option<Vec<_>>>()?;
    slice_at(subject, &indices)
}

/// Descend through fixed indices and rebuild every open axis in order.
fn slice_at<T: MatrixValue>(subject: &T, indices: &[Option<Literal>]) -> Option<T> {
    let Some((index, rest)) = indices.split_first() else {
        return Some(subject.clone());
    };
    let AbstractLiteral::Matrix(elements, domain) = subject.as_nested_matrix()? else {
        return None;
    };
    if let Some(index) = index {
        let ground = Into::<DomainPtr>::into(domain.clone()).resolve().ok()?;
        let position = match ground.values() {
            Ok(mut values) => values.position(|value| value.essence_eq(index))?,
            Err(_) if matches!(ground.as_ref(), GroundDomain::Int(ranges, _) if ranges.as_slice() == [Range::UnboundedR(1)]) =>
            {
                let Literal::Int(index) = index else {
                    return None;
                };
                usize::try_from(index.checked_sub(1)?).ok()?
            }
            Err(_) => return None,
        };
        slice_at(elements.get(position)?, rest)
    } else {
        let rows = elements
            .iter()
            .map(|e| slice_at(e, rest))
            .collect::<Option<Vec<_>>>()?;
        Some(AbstractLiteral::Matrix(rows, domain.clone()).into())
    }
}

/// This is the same as `m[x]` except when `m` is of the forms:
///
/// - `n[..]`, then it produces n[x] instead of n[..][x]
/// - `flatten(n)`, then it produces `n[y]` instead of `flatten(n)[y]`,
///   where `y` is the full index corresponding to flat index `x`
///
/// # Returns
/// + `Some(expr)` if the safe indexing could be constructed
/// + `None` if it could not be constructed (e.g. invalid index type)
pub fn safe_index_optimised(m: Expr, idx: Literal) -> Option<Expr> {
    match m {
        Expr::SafeSlice(_, mat, idxs) => {
            let mut idxs = idxs;
            *idxs.iter_mut().find(|index| index.is_none())? = Some(idx.into());
            if idxs.iter().any(Option::is_none) {
                Some(Expr::SafeSlice(Metadata::new(), mat, idxs))
            } else {
                Some(Expr::SafeIndex(
                    Metadata::new(),
                    mat,
                    idxs.into_iter().flatten().collect(),
                ))
            }
        }
        Expr::Flatten(_, None, inner) => {
            let Literal::Int(index) = idx else {
                return None;
            };

            let index_domains = bound_index_domains_of_expr(inner.as_ref())?;
            let flat_index = flat_index_to_full_index(&index_domains, index)?;
            let flat_index: Vec<Expr> = flat_index.into_iter().map(Into::into).collect();

            Some(Expr::SafeIndex(Metadata::new(), inner, flat_index))
        }
        _ => Some(Expr::SafeIndex(
            Metadata::new(),
            Moo::new(m),
            vec![idx.into()],
        )),
    }
}

// ====================
// = Internal helpers =
// ====================

/// Bound an open integer axis to the labels used by a matrix literal.
pub fn bound_index_domain_from_length(domain: Moo<GroundDomain>, len: usize) -> Moo<GroundDomain> {
    let GroundDomain::Int(ranges, representation) = domain.as_ref() else {
        return domain;
    };
    if ranges.iter().all(Range::is_finite) {
        return domain;
    }

    // A single axis without a lower bound uses the usual one-based list indices.
    let ranges = match ranges.as_slice() {
        [Range::Unbounded | Range::UnboundedL(_)] => vec![Range::UnboundedR(1)],
        ranges if ranges.iter().all(|r| r.low().is_some()) => {
            let nonempty = ranges
                .iter()
                .filter(|r| !r.is_empty())
                .cloned()
                .collect_vec();
            Range::squeeze(&nonempty)
        }
        _ => return domain,
    };
    let mut remaining = len as u64;
    let mut bounded = Vec::new();
    for range in ranges.iter().sorted_by_key(|r| r.low()) {
        if remaining == 0 {
            break;
        }
        let low = *range.low().expect("integer axis has a lower bound");
        let high = range.high().copied().unwrap_or(i32::MAX);
        if low <= high {
            let count = remaining.min((i64::from(high) - i64::from(low) + 1) as u64);
            bounded.push(Range::Bounded(
                low,
                (i64::from(low) + count as i64 - 1) as i32,
            ));
            remaining -= count;
        }
    }
    Moo::new(GroundDomain::Int(bounded, representation.clone()))
}

/// Things that can appear inside a matrix.
///
/// This is a helper trait to unify matrix operations on `Expression::AbstractLiteral`
/// and `AbstractLiteral<Literal>`
pub trait MatrixValue:
    AbstractLiteralValue + Sized + From<AbstractLiteral<Self>> + Biplate<AbstractLiteral<Self>>
{
    /// Shape in inner-to-outer order, including rows folded into constants.
    fn nested_shape(&self) -> Option<MatrixShape<Self::Dom>> {
        self.as_nested_matrix().and_then(shape_of_inner)
    }

    /// If this element is a nested matrix, return a reference to it
    fn as_nested_matrix(&self) -> Option<&AbstractLiteral<Self>>;
    /// If this element is a nested matrix, consume it and return the matrix
    fn into_nested_matrix(self) -> Result<AbstractLiteral<Self>, Self>;
}

impl MatrixValue for Literal {
    #[inline]
    fn as_nested_matrix(&self) -> Option<&AbstractLiteral<Literal>> {
        match self {
            Literal::AbstractLiteral(m @ AbstractLiteral::Matrix(..)) => Some(m),
            _ => None,
        }
    }

    #[inline]
    fn into_nested_matrix(self) -> Result<AbstractLiteral<Literal>, Self> {
        match self {
            Literal::AbstractLiteral(m @ AbstractLiteral::Matrix(..)) => Ok(m),
            other => Err(other),
        }
    }
}

impl MatrixValue for Expr {
    fn nested_shape(&self) -> Option<MatrixShape<DomainPtr>> {
        match self {
            Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(row))) => {
                shape_of_inner(row).map(Into::into)
            }
            _ => self.as_nested_matrix().and_then(shape_of_inner),
        }
    }

    #[inline]
    fn as_nested_matrix(&self) -> Option<&AbstractLiteral<Expr>> {
        match self {
            Expr::AbstractLiteral(_, m @ AbstractLiteral::Matrix(..)) => Some(m),
            _ => None,
        }
    }

    #[inline]
    fn into_nested_matrix(self) -> Result<AbstractLiteral<Expr>, Self> {
        match self {
            Expr::AbstractLiteral(_, m @ AbstractLiteral::Matrix(..)) => Ok(m),
            other => Err(other),
        }
    }
}
