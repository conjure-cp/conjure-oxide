//! Lower a two-dimensional constant lookup directly to its graph.
use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, GroundDomain, Literal as Lit, Range, Reference,
    eval_constant, matrix,
};

/// Integer selectors and result, followed by their allowed tuples.
pub(super) struct Lookup<'a> {
    pub inputs: [&'a Reference; 3],
    pub rows: Vec<Vec<i32>>,
}

/// `z = M[k,i,j] ~~> table([i,j,z], allowed)` for a constant matrix and prefix.
/// The three variables must be distinct integers. Both indices must be in
/// bounds on dense axes, even for SafeIndex, so masked lookups stay valid.
pub(super) fn constant_lookup(expr: &Expr) -> Option<Lookup<'_>> {
    let Expr::Eq(_, a, b) = expr else {
        return None;
    };
    let (result, lookup) = match (a.as_ref(), b.as_ref()) {
        (Expr::Atomic(_, Atom::Reference(r)), lookup)
        | (lookup, Expr::Atomic(_, Atom::Reference(r))) => (r, lookup),
        _ => return None,
    };
    let (Expr::UnsafeIndex(_, subject, indices) | Expr::SafeIndex(_, subject, indices)) = lookup
    else {
        return None;
    };
    let [
        prefix @ ..,
        Expr::Atomic(_, Atom::Reference(i)),
        Expr::Atomic(_, Atom::Reference(j)),
    ] = indices.as_slice()
    else {
        return None;
    };
    if i.id() == j.id()
        || i.id() == result.id()
        || j.id() == result.id()
        || [i, j, result].iter().any(|r| r.ptr().as_find().is_none())
    {
        return None;
    }
    let prefix = prefix
        .iter()
        .map(eval_constant)
        .collect::<Option<Vec<_>>>()?;
    let graph = |value: &Lit| {
        let matrix = matrix::literal_cell(value, &prefix)?;
        lookup_table(matrix, i, j, result)
    };
    subject
        .with_resolved(|body| match body {
            Expr::Atomic(_, Atom::Literal(value)) => graph(value),
            Expr::AbstractLiteral(_, AbstractLiteral::Matrix(..)) => graph(&eval_constant(body)?),
            _ => None,
        })
        .flatten()
        .map(|rows| Lookup {
            inputs: [i, j, result],
            rows,
        })
}

/// Dense axes may start anywhere. Leave sparse axes and partially defined
/// lookups to the general indexing and definedness rules.
fn first_label(axis: &GroundDomain, index: &Reference) -> Option<i32> {
    let GroundDomain::Int(ranges, _) = axis else {
        return None;
    };
    let [range] = ranges.as_slice() else {
        return None;
    };
    let low = *range.low()?;
    let high = *range.high()?;
    let domain = index.resolved_domain()?;
    let GroundDomain::Int(labels, _) = domain.as_ref() else {
        return None;
    };
    (*Range::low_of(labels)? >= low && *Range::high_of(labels)? <= high).then_some(low)
}

fn lookup_table(
    matrix: &Lit,
    i: &Reference,
    j: &Reference,
    result: &Reference,
) -> Option<Vec<Vec<i32>>> {
    let Lit::AbstractLiteral(m @ AbstractLiteral::Matrix(rows, _)) = matrix else {
        return None;
    };
    let axes = matrix::literal_index_domains(m)?;
    let [outer, inner] = axes.as_slice() else {
        return None;
    };
    let start_i = first_label(outer, i)?;
    let start_j = first_label(inner, j)?;
    let output = result.resolved_domain()?;
    let GroundDomain::Int(ranges, _) = output.as_ref() else {
        return None;
    };
    // Table variables are DISCRETE in Minion. Do not turn a small lookup
    // into a domain allocation spanning potentially billions of values.
    let span = u64::from(Range::low_of(ranges)?.abs_diff(*Range::high_of(ranges)?)) + 1;
    let columns = inner.length().ok()?;
    if outer.length().ok()? != rows.len() as u64 || span > columns.checked_mul(rows.len() as u64)? {
        return None;
    }
    let mut tuples = Vec::new();
    for (offset, row) in rows.iter().enumerate() {
        let Lit::AbstractLiteral(AbstractLiteral::Matrix(entries, axis)) = row else {
            return None;
        };
        if entries.len() as u64 != columns
            || matrix::bound_index_domain_from_length(axis.clone(), entries.len()) != *inner
        {
            return None;
        }
        let x = start_i.checked_add(i32::try_from(offset).ok()?)?;
        for (position, cell) in entries.iter().enumerate() {
            let Lit::Int(value) = cell else { return None };
            if output.contains(cell).ok()? {
                let y = start_j.checked_add(i32::try_from(position).ok()?)?;
                tuples.push(vec![x, y, *value]);
            }
        }
    }
    Some(tuples)
}
