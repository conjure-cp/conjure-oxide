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

/// Inspect projections and row operations through any value lettings that name them.
fn is_computed_relation(expr: &Expr) -> bool {
    match expr {
        Expr::RelationProj(..) => eval_constant(expr).is_none(),
        Expr::Union(..) | Expr::Intersect(..) | Expr::Difference(..) => matches!(
            expr.try_return_type(),
            Some(conjure_cp::ast::ReturnType::Relation(_))
        ),
        Expr::Atomic(_, Atom::Reference(reference)) => reference
            .with_alias_body(is_computed_relation)
            .unwrap_or(false),
        _ => false,
    }
}

/// Iterate over a computed relation using its tuple domain and a membership guard.
#[register_rule("Base", 8600, [Comprehension])]
fn lower_computed_relation_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    crate::passes::comprehensions::membership::lower_membership_generator(expr, |source| {
        // A decision relation has a generator specific to its representation.
        if matches!(source, Expr::Atomic(_, Atom::Reference(_))) {
            return false;
        }
        matches!(
            source.try_return_type(),
            Some(conjure_cp::ast::ReturnType::Relation(_))
        )
    })
}

/// Compare relations over the union of their possible rows.
/// `r = s ~~> and([(t in r) = (t in s) | t : T])` for finite tuple domain T.
/// A row outside either domain is absent on that side.
fn compare_rows(a: &Expr, b: &Expr, negate: bool) -> Result<Expr, ApplicationError> {
    let rows = relation_rows(a)?
        .into_iter()
        .merge_join_by(relation_rows(b)?, |a, b| a.0.essence_cmp(&b.0));
    let equalities = rows
        .map(|row| match row {
            EitherOrBoth::Both((_, left), (_, right)) => essence_expr!(&left = &right),
            EitherOrBoth::Left((_, present)) | EitherOrBoth::Right((_, present)) => {
                essence_expr!(!&present)
            }
        })
        .collect_vec();
    let equal = Expr::And(Metadata::new(), Moo::new(into_matrix_expr![equalities]));
    Ok(if !negate {
        equal
    } else {
        essence_expr!(!&equal)
    })
}

/// `r = s ~~> and([(t in r) = (t in s) | t : T])` for decision relations.
#[register_rule("Minion", 8500, [Eq, Neq])]
fn compare_decision_relations(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (a, b, negate) = crate::shared::utils::as_eq_or_neq(expr)?;
    if !matches!(
        a.try_return_type(),
        Some(conjure_cp::ast::ReturnType::Relation(_))
    ) || !(matches!(a, Expr::Atomic(_, Atom::Reference(_)))
        || matches!(b, Expr::Atomic(_, Atom::Reference(_))))
    {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(compare_rows(a, b, negate)?))
}

/// Compare, count or look up distinct rows of a computed relation.
/// `|r union s| ~~> sum([toInt(t in r \/ t in s) | t : T])`.
/// `t in (r - s) ~~> t in r /\ !(t in s)`, similarly for intersection.
#[register_rule("Base", 8700, [Eq, Neq, Card, In])]
fn lower_relation_projection(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let value = match expr {
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b)
            if is_computed_relation(a) || is_computed_relation(b) =>
        {
            compare_rows(a, b, matches!(expr, Expr::Neq(..)))?
        }
        Expr::Card(_, relation) if is_computed_relation(relation) => {
            let counts = relation_rows(relation)?
                .into_iter()
                .map(|(_, present)| Expr::ToInt(Metadata::new(), Moo::new(present)))
                .collect_vec();
            Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr![counts]))
        }
        Expr::In(_, member, relation) if is_computed_relation(relation) => {
            let alternatives = relation_rows(relation)?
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

/// Candidate rows may still contain decision expressions in their retained columns.
type CandidateRows = Vec<(Vec<Expr>, Expr)>;

/// Return each distinct tuple with the condition for its membership, in Essence order.
fn relation_rows(relation: &Expr) -> Result<Rows, ApplicationError> {
    let mut rows = Vec::new();
    for (fields, present) in candidate_rows(relation, &[])? {
        let choices = fields
            .iter()
            .map(|field| {
                if let Some(value) = eval_constant(field) {
                    return Ok(vec![(value, None)]);
                }
                let domain = field.domain_of().ok_or(RuleNotApplicable)?;
                let values = domain.values().map_err(|_| RuleNotApplicable)?;
                Ok(values
                    .map(|value| {
                        let literal = Expr::from(value.clone());
                        (value, Some(essence_expr!(&field = &literal)))
                    })
                    .collect_vec())
            })
            .collect::<Result<Vec<_>, ApplicationError>>()?;
        for tuple in choices.into_iter().multi_cartesian_product() {
            let (fields, guards): (Vec<_>, Vec<_>) = tuple.into_iter().unzip();
            let guard = guarded_row(present.clone(), guards.into_iter().flatten().collect());
            rows.push((Literal::from(AbstractLiteral::Tuple(fields)), guard));
        }
    }
    rows.sort_by(|a, b| a.0.essence_cmp(&b.0));
    Ok(rows
        .chunk_by(|a, b| a.0.essence_eq(&b.0))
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

/// Read source rows before enumerating values, so fixed fields can be compared directly.
fn candidate_rows(
    relation: &Expr,
    fixed: &[Option<Literal>],
) -> Result<CandidateRows, ApplicationError> {
    if let Expr::Atomic(_, Atom::Reference(reference)) = relation
        && let Some(rows) = reference.with_alias_body(|body| candidate_rows(body, fixed))
    {
        return rows;
    }
    if let Some(Literal::AbstractLiteral(AbstractLiteral::Relation(rows))) = eval_constant(relation)
    {
        return Ok(rows
            .into_iter()
            .map(|row| (row.into_iter().map(Expr::from).collect(), Expr::from(true)))
            .collect());
    }
    match relation {
        Expr::AbstractLiteral(_, AbstractLiteral::Relation(rows))
            if matches!(relation.definedness(), Definedness::Total) =>
        {
            Ok(rows
                .iter()
                .map(|row| (row.clone(), Expr::from(true)))
                .collect())
        }
        // relation_rows merges equal rows by disjoining their presence guards.
        Expr::Union(_, a, b) => {
            let mut rows = candidate_rows(a, fixed)?;
            rows.extend(candidate_rows(b, fixed)?);
            Ok(rows)
        }
        Expr::Intersect(_, a, b) | Expr::Difference(_, a, b) => {
            let mut rows = candidate_rows(a, fixed)?;
            for (fields, present) in &mut rows {
                let tuple: Expr = AbstractLiteral::Tuple(fields.clone()).into();
                let member = Expr::In(Metadata::new(), Moo::new(tuple), b.clone());
                let keep = if matches!(relation, Expr::Difference(..)) {
                    essence_expr!(!&member)
                } else {
                    member
                };
                *present = guarded_row(present.clone(), vec![keep]);
            }
            Ok(rows)
        }
        Expr::RelationProj(_, source, pattern) if pattern.iter().any(Option::is_none) => {
            projected_rows(source, pattern)
        }
        _ => reference_rows(relation, fixed),
    }
}

/// A row survives when it is present in the source and all its field comparisons hold.
fn guarded_row(present: Expr, mut conditions: Vec<Expr>) -> Expr {
    if conditions.is_empty() {
        return present;
    }
    conditions.push(present);
    Expr::And(Metadata::new(), Moo::new(into_matrix_expr![conditions]))
}

/// Retain the wildcard fields of each row that matches the fixed arguments.
fn projected_rows(
    source: &Expr,
    pattern: &[Option<Expr>],
) -> Result<CandidateRows, ApplicationError> {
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
    'row: for (fields, present) in candidate_rows(source, &fixed)? {
        if fields.len() != pattern.len() {
            return Err(RuleNotApplicable);
        }
        let mut retained = Vec::new();
        let mut conditions = Vec::new();
        for ((field, key), constant) in fields.into_iter().zip(pattern).zip(&fixed) {
            if let Some(key) = key {
                if let Some(constant) = constant
                    && let Some(value) = eval_constant(&field)
                {
                    if !value.essence_eq(constant) {
                        continue 'row;
                    }
                } else {
                    conditions.push(essence_expr!(&field = &key));
                }
            } else {
                retained.push(field);
            }
        }
        rows.push((retained, guarded_row(present, conditions)));
    }
    Ok(rows)
}

/// Enumerate tuples of a decision relation, restricting constant columns before taking the product.
fn reference_rows(
    relation: &Expr,
    fixed: &[Option<Literal>],
) -> Result<CandidateRows, ApplicationError> {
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
            let tuple = Literal::from(AbstractLiteral::Tuple(fields.clone()));
            let present = Expr::In(
                Metadata::new(),
                Moo::new(Expr::from(tuple)),
                Moo::new(relation.clone()),
            );
            (fields.into_iter().map(Expr::from).collect(), present)
        })
        .collect())
}
