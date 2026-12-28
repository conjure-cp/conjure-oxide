//! Lower a two-dimensional constant lookup directly to its graph.
use super::*;
use conjure_cp::ast::matrix;

/// `z = M[k,i,j]` becomes one table on `[i,j,z]` after selecting the constant
/// prefix. Require total indices even for SafeIndex: a surrounding bubble can
/// mask an invalid access and the table must not constrain that branch.
#[register_rule("Minion", 9150, [Eq / UnsafeIndex, Eq / SafeIndex])]
fn constant_matrix_lookup_to_table(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    let (result, lookup) = match (a.as_ref(), b.as_ref()) {
        (Expr::Atomic(_, Atom::Reference(r)), lookup)
        | (lookup, Expr::Atomic(_, Atom::Reference(r))) => (r, lookup),
        _ => return Err(RuleNotApplicable),
    };
    let (Expr::UnsafeIndex(_, subject, indices) | Expr::SafeIndex(_, subject, indices)) = lookup
    else {
        return Err(RuleNotApplicable);
    };
    let [
        prefix @ ..,
        Expr::Atomic(_, Atom::Reference(i)),
        Expr::Atomic(_, Atom::Reference(j)),
    ] = indices.as_slice()
    else {
        return Err(RuleNotApplicable);
    };
    if i.id() == j.id()
        || i.id() == result.id()
        || j.id() == result.id()
        || [i, j, result].iter().any(|r| r.ptr().as_find().is_none())
    {
        return Err(RuleNotApplicable);
    }
    let prefix = prefix
        .iter()
        .map(eval_constant)
        .collect::<Option<Vec<_>>>()
        .ok_or(RuleNotApplicable)?;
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
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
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

fn lookup_table(matrix: &Lit, i: &Reference, j: &Reference, result: &Reference) -> Option<Expr> {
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
    if tuples.is_empty() {
        return Some(false.into());
    }
    let inputs = [i, j, result].map(|r| Atom::Reference(r.clone()));
    Some(Expr::FlatTable(
        Metadata::new(),
        inputs.into(),
        tuples,
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::DeclarationPtr;

    fn variable(name: &str, lo: i32, hi: i32) -> Reference {
        Reference::new(DeclarationPtr::new_find(
            Name::user(name),
            Domain::int(vec![Range::Bounded(lo, hi)]),
        ))
    }

    #[test]
    fn lookup_uses_labels_and_excludes_unreachable_results() {
        let row = |lo, a, b| {
            Lit::AbstractLiteral(AbstractLiteral::Matrix(
                vec![Lit::Int(a), Lit::Int(b)],
                Moo::new(GroundDomain::Int(vec![Range::Bounded(lo, lo + 1)], None)),
            ))
        };
        let matrix = Lit::AbstractLiteral(AbstractLiteral::Matrix(
            vec![row(3, 0, 2), row(3, 1, 0)],
            Moo::new(GroundDomain::Int(vec![Range::Bounded(-1, 0)], None)),
        ));
        let i = variable("i", -1, 0);
        let j = variable("j", 3, 4);
        let z = variable("z", 1, 2);
        let Some(Expr::FlatTable(_, _, rows, false)) = lookup_table(&matrix, &i, &j, &z) else {
            panic!("expected a positive table")
        };
        assert_eq!(rows, [vec![-1, 4, 2], vec![0, 3, 1]]);
        assert!(lookup_table(&matrix, &i, &variable("outside", 2, 4), &z).is_none());
        assert!(lookup_table(&matrix, &i, &j, &variable("wide", 1, i32::MAX)).is_none());
    }
}
