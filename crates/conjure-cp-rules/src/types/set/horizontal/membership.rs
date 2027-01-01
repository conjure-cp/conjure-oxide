use conjure_cp::{
    ast::{AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, SymbolTable},
    into_matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// `x in (a intersect b)` becomes membership in both operands.
#[register_rule("Base", 8700, [In])]
fn membership_in_intersection(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, collection) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Intersect(_, a, b) = collection.as_ref() else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(into_matrix_expr![vec![
            Expr::In(Metadata::new(), member.clone(), a.clone()),
            Expr::In(Metadata::new(), member.clone(), b.clone()),
        ]]),
    )))
}

/// `x in (a union b)` becomes membership in either operand, including outside generators.
#[register_rule("Base", 8700, [In])]
fn membership_in_union(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, collection) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Union(_, a, b) = collection.as_ref() else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(Expr::Or(
        Metadata::new(),
        Moo::new(into_matrix_expr![vec![
            Expr::In(Metadata::new(), member.clone(), a.clone()),
            Expr::In(Metadata::new(), member.clone(), b.clone()),
        ]]),
    )))
}

/// `x in {a, b, c}` ~~> `or([x = a, x = b, x = c])`.
/// A constant matrix, e.g. `x in [1,2,3]`, has the same membership test.
///
/// `x in {} ~~> false` for every member type, including records without a scalar representation.
/// Membership in a set written out in full does not depend on a representation, so this holds for
/// any element type. Minion's `w-inset` covers the common case of an atomic member and integer
/// elements, so that case is left to `in_set`; this rule picks up everything else, such as a tuple
/// in a set of tuples.
#[register_rule("Base", 8700, [In])]
fn membership_in_set_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, collection) = expr else {
        return Err(RuleNotApplicable);
    };

    if let Expr::Atomic(
        _,
        Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Matrix(values, _))),
    ) = collection.as_ref()
    {
        return Ok(expand_membership(
            member,
            values.iter().cloned().map(Expr::from).collect(),
        ));
    }
    let elements = set_literal_elements(collection).ok_or(RuleNotApplicable)?;

    if minion_w_inset_applies(&elements) {
        return Err(RuleNotApplicable);
    }

    Ok(expand_membership(member, elements))
}

/// SAT and SMT use numeric equalities for the sets handled by Minion's native constraint.
#[register_rule(["SAT", "Smt"], 8700, [In])]
fn membership_in_integer_set_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, collection) = expr else {
        return Err(RuleNotApplicable);
    };
    let elements = set_literal_elements(collection).ok_or(RuleNotApplicable)?;
    if !minion_w_inset_applies(&elements) {
        return Err(RuleNotApplicable);
    }
    Ok(expand_membership(member, elements))
}

fn expand_membership(member: &Expr, elements: Vec<Expr>) -> RuleEffect {
    if elements.is_empty() {
        return RuleEffect::pure(false.into());
    }

    let disjuncts = elements
        .into_iter()
        .map(|element| Expr::Eq(Metadata::new(), Moo::new(member.clone()), Moo::new(element)))
        .collect();

    RuleEffect::pure(Expr::Or(
        Metadata::new(),
        Moo::new(into_matrix_expr![disjuncts]),
    ))
}

/// The elements of a set written out in full, in either the literal or the expression form.
pub(super) fn set_literal_elements(collection: &Expr) -> Option<Vec<Expr>> {
    match collection {
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(elements))),
        ) => Some(
            elements
                .iter()
                .map(|literal| Expr::Atomic(Metadata::new(), Atom::Literal(literal.clone())))
                .collect(),
        ),
        Expr::AbstractLiteral(_, AbstractLiteral::Set(elements)) => Some(elements.clone()),
        Expr::Atomic(_, Atom::Reference(reference)) => {
            reference.with_alias_body(set_literal_elements)?
        }
        _ => None,
    }
}

/// Whether `in_set` can lower this membership to Minion's `w-inset` instead.
///
/// Only the elements are checked, not the member: the member may still be an index or another
/// expression that later rules reduce to an atom, and pre-empting that here would replace a native
/// `w-inset` with a disjunction.
fn minion_w_inset_applies(elements: &[Expr]) -> bool {
    !elements.is_empty() && elements.iter().all(|element| {
        matches!(element, Expr::Atomic(_, Atom::Literal(literal)) if i32::try_from(literal).is_ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::eval_constant;

    #[test]
    fn compound_membership_preserves_all_small_set_values() {
        let set = |mask: i32| {
            Expr::from(Literal::AbstractLiteral(AbstractLiteral::Set(
                (0..3)
                    .filter(|n| mask & (1 << n) != 0)
                    .map(Literal::Int)
                    .collect(),
            )))
        };
        for a in 0..8 {
            for b in 0..8 {
                for member in -1..=3 {
                    let a = Moo::new(set(a));
                    let b = Moo::new(set(b));
                    for collection in [
                        Expr::Union(Metadata::new(), a.clone(), b.clone()),
                        Expr::Intersect(Metadata::new(), a.clone(), b.clone()),
                    ] {
                        let expr = Expr::In(
                            Metadata::new(),
                            Moo::new(member.into()),
                            Moo::new(collection),
                        );
                        let rewritten = match membership_in_union(&expr, &SymbolTable::new()) {
                            Ok(result) => result,
                            Err(_) => {
                                membership_in_intersection(&expr, &SymbolTable::new()).unwrap()
                            }
                        };
                        assert_eq!(
                            eval_constant(&rewritten.new_expression),
                            eval_constant(&expr)
                        );
                    }
                }
            }
        }
    }
}

/// Select a set by its original label, after any bounds guard has been separated.
/// `x in [a,b][i] ~~> (i=1 /\ x in a) \/ (i=2 /\ x in b)`.
/// `a[i] = s ~~> or([i = j /\ a[j] = s | j : I])` for labels I.
/// `|a[i]| ~~> [|s| | s <- a][i]` retaining the same labels.
#[register_rule("Minion", 8600, [In, Card, Eq, Neq])]
fn indexed_set_operation(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{ReturnType, eval_constant};
    let (set, other) = match expr {
        Expr::In(_, _, set) | Expr::Card(_, set) => (set, None),
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b) => {
            if matches!(a.as_ref(), Expr::SafeIndex(..)) {
                (a, Some(b))
            } else {
                (b, Some(a))
            }
        }
        _ => return Err(RuleNotApplicable),
    };
    let Expr::SafeIndex(_, matrix, indices) = set.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let [index] = indices.as_slice() else {
        return Err(RuleNotApplicable);
    };
    if matches!(index, Expr::IndexOf(..))
        || eval_constant(index).is_some()
        || !matches!(set.try_return_type(), Some(ReturnType::Set(_)))
    {
        return Err(RuleNotApplicable);
    }
    let (sets, domain) = matrix
        .as_ref()
        .clone()
        .unwrap_matrix_unchecked()
        .ok_or(RuleNotApplicable)?;
    if let Expr::Card(..) = expr {
        let counts: Vec<_> = sets
            .into_iter()
            .map(|s| Expr::Card(Metadata::new(), Moo::new(s)))
            .collect();
        let matrix: Expr = AbstractLiteral::Matrix(counts, domain).into();
        return Ok(RuleEffect::pure(Expr::SafeIndex(
            Metadata::new(),
            Moo::new(matrix),
            indices.clone(),
        )));
    }

    let labels: Vec<Literal> = if matrix.is_list() {
        let n = i32::try_from(sets.len()).map_err(|_| RuleNotApplicable)?;
        (1..=n).map(Literal::Int).collect()
    } else {
        domain.values().map_err(|_| RuleNotApplicable)?.collect()
    };
    if labels.len() != sets.len() {
        return Err(RuleNotApplicable);
    }
    let mut choices = Vec::new();
    for (label, entry) in labels.into_iter().zip(sets) {
        let here = Expr::Eq(
            Metadata::new(),
            Moo::new(index.clone()),
            Moo::new(label.into()),
        );
        let present = match expr {
            Expr::In(_, member, _) => Expr::In(Metadata::new(), member.clone(), Moo::new(entry)),
            Expr::Eq(..) | Expr::Neq(..) => {
                let other = other.ok_or(RuleNotApplicable)?;
                crate::shared::utils::eq_or_neq(
                    matches!(expr, Expr::Neq(..)),
                    entry,
                    other.as_ref().clone(),
                )
            }
            _ => return Err(RuleNotApplicable),
        };
        choices.push(Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![here, present]),
        ));
    }
    Ok(RuleEffect::pure(Expr::Or(
        Metadata::new(),
        Moo::new(into_matrix_expr![choices]),
    )))
}
