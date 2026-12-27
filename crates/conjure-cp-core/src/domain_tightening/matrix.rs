//! Per-cell sizes for small matrices. Infer uniform constraints on the matrix
//! element domain symbolically in the main pass. Specialise individual cells
//! here only when all the sizes are known.

use super::{narrow::size_mut, plain_literal};
use crate::ast::{
    Atom, DeclarationPtr, Expression as Expr, GroundDomain, Literal, Moo, Range,
    comprehension::ComprehensionQualifier, eval_constant, matrix, serde::ObjId,
};
use crate::collections::HashMap;

/// Limit work that materialises index tuples, including for constant matrices.
const MAX_CELLS: usize = 4096;
/// Cardinalities keyed by the original axis labels. A negative size marks a conflict.
type Cells = HashMap<Vec<Literal>, i32>;

/// Collect equalities such as `|rows[i]| = |clues[i]|` and specialise a
/// matrix only when every cell has a consistent size.
pub(super) fn tighten(constraints: &[&Expr]) {
    let mut facts: HashMap<ObjId, (DeclarationPtr, Cells)> = HashMap::default();
    for &constraint in constraints {
        let (body, generator) = match constraint {
            Expr::Comprehension(_, comp) => {
                let [ComprehensionQualifier::Generator { ptr }] = comp.qualifiers.as_slice() else {
                    continue;
                };
                (&comp.return_expression, Some(ptr))
            }
            expr => (expr, None),
        };
        let Expr::Eq(_, a, b) = body else { continue };
        for (subject, size) in [(a, b), (b, a)] {
            let Expr::Card(_, collection) = subject.as_ref() else {
                continue;
            };
            let Some((matrix, indices)) = indexed(collection) else {
                continue;
            };
            let Expr::Atomic(_, Atom::Reference(r)) = matrix else {
                continue;
            };
            if r.ptr().as_find().is_none() {
                continue;
            }
            let Some(source) = Sizes::read(size) else {
                continue;
            };
            let cells = &mut facts
                .entry(r.id())
                .or_insert_with(|| (r.ptr().clone(), Cells::default()))
                .1;
            if let Some(ptr) = generator {
                let Some(axis) = ptr.domain().and_then(|d| d.resolve().ok()) else {
                    continue;
                };
                if !small_axis(&axis) {
                    continue;
                }
                let Ok(values) = axis.values() else { continue };
                for value in values {
                    collect(cells, indices, &source, Some((ptr, &value)));
                }
            } else {
                collect(cells, indices, &source, None);
            }
        }
    }
    for (decl, cells) in facts.into_values() {
        apply(decl, cells);
    }
}

/// Split a matrix access into its subject and indices.
fn indexed(expr: &Expr) -> Option<(&Expr, &[Expr])> {
    match expr {
        Expr::UnsafeIndex(_, m, idx) | Expr::SafeIndex(_, m, idx) => Some((m, idx)),
        _ => None,
    }
}

/// A generator and its current index label, absent for direct accesses.
type Binding<'a> = Option<(&'a DeclarationPtr, &'a Literal)>;

/// Evaluate a literal or an alias for one without expanding comprehensions.
fn constant(expr: &Expr) -> Option<Literal> {
    if let Expr::Atomic(_, Atom::Reference(r)) = expr {
        return r
            .with_alias_body(|e| plain_literal(e).then(|| eval_constant(e)).flatten())
            .flatten();
    }
    if plain_literal(expr) {
        eval_constant(expr)
    } else {
        None
    }
}

/// Substitute the bound label and require all other indices to be constant.
fn instantiate(indices: &[Expr], binding: Binding<'_>) -> Option<Vec<Literal>> {
    indices
        .iter()
        .map(|x| {
            if let Some((ptr, value)) = binding
                && let Expr::Atomic(_, Atom::Reference(r)) = x
                && r.ptr() == ptr
            {
                Some(value.clone())
            } else {
                constant(x)
            }
        })
        .collect()
}

/// The known side of a cardinality equality.
enum Sizes<'a> {
    /// The same size applies at every index.
    Fixed(i32),
    /// Index expressions select a size from a constant matrix.
    Indexed(&'a [Expr], Cells),
}

impl<'a> Sizes<'a> {
    /// Read a constant matrix once per equality and cache its cell sizes.
    fn read(size: &'a Expr) -> Option<Self> {
        let Expr::Card(_, x) = size else {
            let Literal::Int(n) = constant(size)? else {
                return None;
            };
            return Some(Self::Fixed(n));
        };
        let Some((m, idx)) = indexed(x) else {
            return Some(Self::Fixed(constant(x)?.cardinality()?));
        };
        let Literal::AbstractLiteral(lit) = constant(m)? else {
            return None;
        };
        let axes = matrix::literal_index_domains(&lit)?;
        let count = axes
            .iter()
            .try_fold(1usize, |n, d| n.checked_mul(d.len_usize().ok()?))?;
        if count > MAX_CELLS || !axes.iter().all(|d| small_axis(d)) {
            return None;
        }
        let mut cells = Cells::default();
        let labels = matrix::try_enumerate_indices(axes).ok()?;
        for (index, value) in labels.zip(matrix::flatten_owned(lit)) {
            cells.insert(index, value.cardinality()?);
        }
        Some(Self::Indexed(idx, cells))
    }
}

/// Record a known size for one cell, marking conflicting facts.
fn collect(
    cells: &mut Cells,
    indices: &[Expr],
    source: &Sizes<'_>,
    binding: Binding<'_>,
) -> Option<()> {
    let labels = instantiate(indices, binding)?;
    let n = match source {
        Sizes::Fixed(n) => *n,
        Sizes::Indexed(idx, data) => *data.get(&instantiate(idx, binding)?)?,
    };
    // On conflicting equalities retain the constraints and skip specialisation.
    cells
        .entry(labels)
        .and_modify(|old| {
            if *old != n {
                *old = -1
            }
        })
        .or_insert(n);
    Some(())
}

/// Install per-cell domains in index order and their common size bounds.
fn apply(mut decl: DeclarationPtr, cells: Cells) -> Option<()> {
    let domain = decl.domain()?.resolve().ok()?;
    let GroundDomain::Matrix(inner, axes, repr) = domain.as_ref() else {
        return None;
    };
    if cells.is_empty() || !axes.iter().all(|d| small_axis(d)) {
        return None;
    }
    let n = matrix::shape_of_dom(&domain).ok()?.size;
    if n == 0 || n > MAX_CELLS || n != cells.len() {
        return None;
    }
    let mut uniform = inner.as_ref().clone();
    let size = size_mut(&mut uniform)?;
    let mut sizes = Vec::with_capacity(cells.len());
    for index in matrix::try_enumerate_indices(axes.clone()).ok()? {
        let &n = cells.get(&index)?;
        if n < 0 || !size.contains(&n) {
            return None;
        }
        sizes.push(Range::Single(n));
    }
    *size = Range::spanning(&sizes);
    let mut domains = Vec::with_capacity(sizes.len());
    for size in sizes {
        let mut cell = uniform.clone();
        *size_mut(&mut cell)? = size;
        domains.push(cell.into());
    }
    let mut var = decl.as_find_mut()?;
    var.domain = GroundDomain::Matrix(Moo::new(uniform), axes.clone(), repr.clone()).into();
    var.element_domains = Some(domains);
    Some(())
}

/// Only materialise scalar axes with a small, known number of labels.
fn small_axis(d: &GroundDomain) -> bool {
    matches!(
        d,
        GroundDomain::Int(..)
            | GroundDomain::Bool
            | GroundDomain::EnumeratedType(..)
            | GroundDomain::UnnamedType(..)
    ) && d.len_usize().is_ok_and(|n| n > 0 && n <= MAX_CELLS)
}
