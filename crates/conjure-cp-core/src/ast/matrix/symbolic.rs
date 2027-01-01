//! Compare the conditions that determine the labels of generated rows.
//! A shared symbolic width proves uniformity but cannot supply an exact
//! index domain for indexing, enumeration or a matrix declaration.

use super::{generated_shape, same_index_domains};
use crate::ast::{
    AbstractLiteral, Expression as Expr, GroundDomain, Literal, Moo, Range, ReturnType,
    comprehension::{Comprehension, ComprehensionQualifier as Q},
    eval::{eval_constant, visit_comprehension_bindings},
};
use crate::domain_tightening::generators;
use crate::objective::expand_value_lettings;
use uniplate::Uniplate;

/// Rows with the same ordered list of tests retain the same number of
/// entries. The cells themselves may differ. Fixed axes still need equal
/// labels, including the labels of the axes beyond the first.
enum Axis {
    Fixed(Moo<GroundDomain>),
    Filtered(Vec<Vec<Expr>>),
    // The same endpoints give the same width, even if tightening is
    // still needed to establish a finite set of candidates.
    Interval(Box<(Expr, Expr)>),
    // Branches may use different labels. Two rows still agree if
    // they make the same choice and agree in each branch.
    Choice(Box<(Expr, Axis, Axis)>),
}

impl PartialEq for Axis {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Fixed(x), Self::Fixed(y)) => {
                same_index_domains(std::slice::from_ref(x), std::slice::from_ref(y))
            }
            (Self::Filtered(x), Self::Filtered(y)) => x == y,
            (Self::Interval(x), Self::Interval(y)) => x == y,
            (Self::Choice(x), Self::Choice(y)) => x == y,
            _ => false,
        }
    }
}

fn equal(lhs: &[Axis], rhs: &[Axis]) -> bool {
    for (a, b) in lhs.iter().zip(rhs) {
        if a != b {
            return false;
        }
        if matches!(a, Axis::Fixed(x) if x.length() == Ok(0)) {
            return true;
        }
    }
    lhs.len() == rhs.len()
}

/// `match b { true --> x, _ --> y }` and `if b then x else y`
/// make the same choice, even though the first test lowers to b = true.
fn choice(condition: &Expr, yes: &Expr, no: &Expr) -> Option<Vec<Axis>> {
    let test = capture(condition)?;
    let (condition, yes, no) = match &test {
        Expr::Not(_, inner) => (inner.as_ref(), no, yes),
        Expr::Eq(_, lhs, rhs) => match eval_constant(rhs) {
            Some(Literal::Bool(true)) => (lhs.as_ref(), yes, no),
            Some(Literal::Bool(false)) => (lhs.as_ref(), no, yes),
            _ => (&test, yes, no),
        },
        _ => (&test, yes, no),
    };
    if let Some(Literal::Bool(b)) = eval_constant(condition) {
        return shape(if b { yes } else { no }, false);
    }
    let yes = shape(yes, false)?;
    let no = shape(no, false)?;
    if yes.len() != no.len() {
        return None;
    }
    Some(
        yes.into_iter()
            .zip(no)
            .map(|(a, b)| {
                if a == b {
                    a
                } else {
                    Axis::Choice(Box::new((condition.clone(), a, b)))
                }
            })
            .collect(),
    )
}

/// Try the same finite candidates and conditions as expansion, on a
/// detached copy. At this point we have instantiated parameters and have
/// yet to tighten any decision domain using the constraints.
pub(super) fn uniform(matrix: &Expr) -> bool {
    shape(matrix, true).is_some()
}

fn shape(matrix: &Expr, outer: bool) -> Option<Vec<Axis>> {
    matrix.with_resolved(|matrix| {
        if !outer && let Some(axes) = generated_shape(matrix, false) {
            return Some(axes.into_iter().map(Axis::Fixed).collect());
        }
        if let Expr::Comprehension(_, c) = matrix
            && c.qualifiers.iter().any(|q| {
                matches!(q, Q::Generator {ptr}
                if ptr.domain().is_some_and(|d| generators::needs_filter(&d)))
            })
        {
            if let Ok(candidate) = generators::prepare(matrix.clone()) {
                return shape(&candidate, outer);
            }
            if let [Q::Generator { ptr }] = &c.qualifiers[..]
                && !matches!(
                    c.return_expression.try_return_type()?,
                    ReturnType::Matrix(_)
                )
                && let [Range::Bounded(low, high)] = ptr.domain()?.as_int()?.as_slice()
            {
                let lower = capture(&Expr::try_from(low.clone()).ok()?)?;
                let upper = capture(&Expr::try_from(high.clone()).ok()?)?;
                return Some(vec![Axis::Interval(Box::new((lower, upper)))]);
            }
            return None;
        }
        let mut inner = None;
        let mut check = |row: &Expr| {
            if matches!(row.try_return_type()?, ReturnType::Matrix(_)) {
                let axes = shape(row, false)?;
                match &inner {
                    None => inner = Some(axes),
                    Some(previous) if equal(previous, &axes) => (),
                    _ => return None,
                }
            }
            Some(())
        };
        let axis = match matrix {
            Expr::Comprehension(_, comp) if comp.kind.is_matrix() => {
                let mut tests = Vec::new();
                visit_comprehension_bindings(comp, 0, true, &mut |row| {
                    // Capture the tests while the quantified variables
                    // still refer to this particular row and column.
                    if !outer {
                        tests.push(conditions(comp)?);
                    }
                    check(row)
                })?;
                if tests.iter().all(Vec::is_empty) {
                    let end = i32::try_from(tests.len()).ok()?;
                    Axis::Fixed(Moo::new(GroundDomain::Int(
                        vec![Range::Bounded(1, end)],
                        None,
                    )))
                } else {
                    Axis::Filtered(tests)
                }
            }
            Expr::AbstractLiteral(_, AbstractLiteral::Matrix(rows, axis)) => {
                for row in rows {
                    check(row)?;
                }
                Axis::Fixed(super::bound_index_domain_from_length(
                    axis.resolve().ok()?,
                    rows.len(),
                ))
            }
            Expr::IfThenElse(_, condition, yes, no) => return choice(condition, yes, no),
            Expr::Match(_, value, arms) => {
                return shape(&crate::ast::matching::lower(value, arms)?, outer);
            }
            Expr::Bubble(_, source, _)
            | Expr::TypeAnnotation(_, source, _)
            | Expr::DomainAnnotation(_, source, _) => {
                return shape(source, outer);
            }
            _ => return None,
        };
        let mut result = vec![axis];
        result.extend(inner.unwrap_or_default());
        Some(result)
    })?
}

/// Substitute the current bindings before moving on to the next row.
/// Substitution does not descend into nested scopes or symbolic domains.
fn capture(expr: &Expr) -> Option<Expr> {
    let value = expand_value_lettings(expr);
    if value.any_expression(|e| match e {
        Expr::Comprehension(..) => true,
        Expr::InDomain(_, _, d)
        | Expr::DomainAnnotation(_, _, d)
        | Expr::Restrict(_, _, d)
        | Expr::TypeAnnotation(_, _, d) => d.as_ground().is_none(),
        _ => false,
    }) {
        return None;
    }
    Some(value.transform(&|e| match singleton_cell(&e) {
        Some(lit) => lit.into(),
        None => e,
    }))
}

/// A decision matrix with just one possible cell value can also supply
/// the same bound at different, valid coordinates.
fn singleton_cell(expr: &Expr) -> Option<Literal> {
    let Expr::UnsafeIndex(_, source, indices) = expr else {
        return None;
    };
    let Expr::Atomic(_, crate::ast::Atom::Reference(_)) = source.as_ref() else {
        return None;
    };
    let (cell, axes) = source.domain_of()?.as_matrix()?;
    let cell = cell.resolve().ok()?;
    if cell.length().ok()? != 1 || indices.len() != axes.len() {
        return None;
    }
    for (axis, index) in axes.iter().zip(indices) {
        if !axis.contains(&eval_constant(index)?).ok()? {
            return None;
        }
    }
    cell.values().ok()?.next()
}

fn conditions(comp: &Comprehension) -> Option<Vec<Expr>> {
    fn collect(test: &Expr, tests: &mut Vec<Expr>) {
        if let Expr::And(_, terms) = test
            && let Some(terms) = terms.unwrap_list_ref()
        {
            for term in terms {
                collect(term, tests);
            }
        } else if eval_constant(test) != Some(Literal::Bool(true)) {
            tests.push(test.clone());
        }
    }
    let mut tests = Vec::new();
    for qualifier in &comp.qualifiers {
        if let Q::Condition(guard) = qualifier {
            collect(&capture(guard)?, &mut tests);
        }
    }
    Some(tests)
}
