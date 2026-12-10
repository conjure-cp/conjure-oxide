use conjure_cp::{
    ast::{
        AbstractLiteral, Atom, Definedness, Expression as Expr, Literal, Metadata, Moo,
        SymbolTable, eval_constant,
    },
    essence_expr, into_matrix_expr,
    rule_engine::{
        ApplicationError, ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect,
        register_rule,
    },
};
use itertools::{EitherOrBoth, Itertools};

/// Inspect a projection through any value lettings that name it.
fn is_symbolic_projection(expr: &Expr) -> bool {
    match expr {
        Expr::RelationProj(..) => eval_constant(expr).is_none(),
        Expr::Atomic(_, Atom::Reference(reference)) => reference
            .ptr()
            .as_value_letting()
            .is_some_and(|body| is_symbolic_projection(&body)),
        _ => false,
    }
}

/// Iterate over a computed relation using its tuple domain and a membership guard.
#[register_rule("Base", 8600, [Comprehension])]
fn lower_computed_relation_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    crate::passes::comprehensions::membership::lower_membership_generator(expr, |source| {
        // A decision relation has a generator specific to its representation.
        if let Expr::Atomic(_, Atom::Reference(reference)) = source
            && reference.ptr().as_value_letting().is_none()
        {
            return false;
        }
        matches!(
            source.try_return_type(),
            Some(conjure_cp::ast::ReturnType::Relation(_))
        )
    })
}

/// Compare, count or look up rows of a projected relation using ordinary relation membership.
#[register_rule("Base", 8700, [Eq, Neq, Card, In])]
fn lower_relation_projection(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let value = match expr {
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b)
            if is_symbolic_projection(a) || is_symbolic_projection(b) =>
        {
            let rows = relation_rows(a, &[])?
                .into_iter()
                .merge_join_by(relation_rows(b, &[])?, |a, b| a.0.essence_cmp(&b.0));
            let equalities = rows
                .map(|row| match row {
                    EitherOrBoth::Both((_, left), (_, right)) => essence_expr!(&left = &right),
                    EitherOrBoth::Left((_, present)) | EitherOrBoth::Right((_, present)) => {
                        essence_expr!(!&present)
                    }
                })
                .collect_vec();
            let equal = Expr::And(Metadata::new(), Moo::new(into_matrix_expr![equalities]));
            if matches!(expr, Expr::Eq(..)) {
                equal
            } else {
                essence_expr!(!&equal)
            }
        }
        Expr::Card(_, relation) if is_symbolic_projection(relation) => {
            let counts = relation_rows(relation, &[])?
                .into_iter()
                .map(|(_, present)| Expr::ToInt(Metadata::new(), Moo::new(present)))
                .collect_vec();
            Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr![counts]))
        }
        Expr::In(_, member, relation) if is_symbolic_projection(relation) => {
            let alternatives = relation_rows(relation, &[])?
                .into_iter()
                .map(|(row, present)| {
                    let row = Expr::from(row);
                    Expr::And(
                        Metadata::new(),
                        Moo::new(conjure_cp::matrix_expr![
                            essence_expr!(&row = &member),
                            present
                        ]),
                    )
                })
                .collect_vec();
            Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![alternatives]))
        }
        _ => return Err(RuleNotApplicable),
    };
    Ok(RuleEffect::pure(value))
}

type Rows = Vec<(Literal, Expr)>;

/// Return each possible tuple once, in Essence order, with the condition for its membership.
fn relation_rows(relation: &Expr, fixed: &[Option<Literal>]) -> Result<Rows, ApplicationError> {
    if let Expr::Atomic(_, Atom::Reference(reference)) = relation
        && let Some(body) = reference.ptr().as_value_letting()
    {
        return relation_rows(&body, fixed);
    }
    let mut rows = if let Some(Literal::AbstractLiteral(AbstractLiteral::Relation(rows))) =
        eval_constant(relation)
    {
        rows.into_iter()
            .map(|row| (Literal::from(AbstractLiteral::Tuple(row)), Expr::from(true)))
            .collect_vec()
    } else if let Expr::RelationProj(_, source, pattern) = relation
        && pattern.iter().any(Option::is_none)
    {
        projected_rows(source, pattern)?
    } else {
        reference_rows(relation, fixed)?
    };

    rows.sort_by(|a, b| a.0.essence_cmp(&b.0));
    Ok(rows
        .chunk_by(|a, b| a.0.essence_cmp(&b.0).is_eq())
        .map(|group| {
            let (row, first) = &group[0];
            let present = if group.len() == 1 {
                first.clone()
            } else {
                let alternatives = group
                    .iter()
                    .map(|(_, present)| present.clone())
                    .collect_vec();
                Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![alternatives]))
            };
            (row.clone(), present)
        })
        .collect())
}

/// Retain the wildcard fields of each row that matches the fixed arguments.
fn projected_rows(source: &Expr, pattern: &[Option<Expr>]) -> Result<Rows, ApplicationError> {
    if pattern
        .iter()
        .flatten()
        .any(|key| !matches!(key.definedness(), Definedness::Total))
    {
        return Err(RuleNotApplicable);
    }
    let fixed = pattern
        .iter()
        .map(|key| key.as_ref().and_then(eval_constant))
        .collect_vec();
    let mut rows = Vec::new();
    'row: for (tuple, present) in relation_rows(source, &fixed)? {
        let Literal::AbstractLiteral(AbstractLiteral::Tuple(fields)) = tuple else {
            return Err(RuleNotApplicable);
        };
        if fields.len() != pattern.len() {
            return Err(RuleNotApplicable);
        }
        let mut retained = Vec::new();
        let mut conditions = Vec::new();
        for ((field, key), constant) in fields.into_iter().zip(pattern).zip(&fixed) {
            match (key, constant) {
                (None, _) => retained.push(field),
                (_, Some(value)) if !field.essence_cmp(value).is_eq() => continue 'row,
                (_, Some(_)) => (),
                (Some(key), None) => {
                    let field = Expr::from(field);
                    conditions.push(essence_expr!(&field = &key));
                }
            }
        }
        let present = if conditions.is_empty() {
            present
        } else {
            conditions.push(present);
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr![conditions]))
        };
        rows.push((Literal::from(AbstractLiteral::Tuple(retained)), present));
    }
    Ok(rows)
}

/// Enumerate tuples of a decision relation, restricting constant columns before taking the product.
fn reference_rows(relation: &Expr, fixed: &[Option<Literal>]) -> Result<Rows, ApplicationError> {
    let Expr::Atomic(_, Atom::Reference(_)) = relation else {
        return Err(RuleNotApplicable);
    };
    let (_, columns) = relation
        .domain_of()
        .and_then(|domain| domain.as_relation())
        .ok_or(RuleNotApplicable)?;
    let mut values = Vec::new();
    for (i, column) in columns.into_iter().enumerate() {
        if let Some(key) = fixed.get(i).and_then(Option::as_ref) {
            if !column.contains(key).map_err(|_| RuleNotApplicable)? {
                return Ok(Vec::new());
            }
            values.push(vec![key.clone()]);
        } else {
            values.push(
                column
                    .values()
                    .map_err(|_| RuleNotApplicable)?
                    .collect_vec(),
            );
        }
    }
    Ok(values
        .into_iter()
        .multi_cartesian_product()
        .map(|fields| {
            let tuple = Literal::from(AbstractLiteral::Tuple(fields));
            let present = Expr::In(
                Metadata::new(),
                Moo::new(Expr::from(tuple.clone())),
                Moo::new(relation.clone()),
            );
            (tuple, present)
        })
        .collect())
}
