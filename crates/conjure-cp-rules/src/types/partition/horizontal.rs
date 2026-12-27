//! Representation-independent rules for partitions, their parts and participants.

use conjure_cp::ast::{
    AbstractLiteral, Atom, DeclarationPtr, Expression as Expr, Literal, Metadata, Moo, Name,
    Reference, ReturnType, SymbolTable, SymbolTablePtr, Typeable,
    ac_operators::ACOperatorKind,
    comprehension::{ComprehensionBuilder, ComprehensionQualifier},
    eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{essence_expr, into_matrix_expr};
use uniplate::{Biplate, Uniplate};

/// Recognise a partition operand after resolving its type.
fn is_partition(e: &Expr) -> bool {
    matches!(e.return_type(), ReturnType::Partition(_))
}

/// Look through lettings before projecting a partition with decision-valued parts.
fn literal_parts(p: &Expr) -> Option<Vec<Vec<Expr>>> {
    p.with_resolved(|value| match value {
        Expr::AbstractLiteral(_, AbstractLiteral::Partition(parts)) => Some(parts.clone()),
        _ => None,
    })?
}

/// Two parts must be identical or disjoint. Repeated parts count only once.
fn parts_guard(parts: &[Vec<Expr>]) -> Option<Expr> {
    // Two singletons either coincide or have no element in common.
    if parts.iter().all(|part| part.len() == 1) {
        return None;
    }
    let set = |part: &[Expr]| Expr::from(AbstractLiteral::Set(part.to_vec()));
    let mut checks = Vec::new();
    for (i, a) in parts.iter().enumerate() {
        for b in &parts[..i] {
            if a.len() == 1 && b.len() == 1 {
                continue;
            }
            let left = set(a);
            let right = set(b);
            let mut distinct = Vec::new();
            for x in a {
                for y in b {
                    distinct.push(essence_expr!(&x != &y));
                }
            }
            let disjoint = ACOperatorKind::And.as_expression(into_matrix_expr![distinct]);
            checks.push(essence_expr!(r"(&left = &right) \/ &disjoint"));
        }
    }
    (!checks.is_empty()).then(|| Expr::And(Metadata::new(), Moo::new(into_matrix_expr![checks])))
}

/// Guard the projection before an enclosing predicate or default sees it.
fn project_parts(parts: &[Vec<Expr>], value: Expr) -> Expr {
    match parts_guard(parts) {
        Some(valid) => Expr::Bubble(Metadata::new(), Moo::new(value), Moo::new(valid)),
        None => value,
    }
}

/// Project each partition before selecting a set, preserving the matrix labels
/// and any bounds guard. For a one-dimensional matrix literal,
/// `parts([p,q][i]) ~~> [parts(p),parts(q)][i]` and likewise for participants.
#[register_rule("Minion", 8900, [Parts, Participants])]
fn project_indexed_partition(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (partition, project) = match expr {
        Expr::Parts(_, p) => (p, Expr::Parts as fn(_, _) -> _),
        Expr::Participants(_, p) => (p, Expr::Participants as fn(_, _) -> _),
        _ => return Err(RuleNotApplicable),
    };
    let selected = partition
        .with_resolved(|body| {
            let (matrix, indices, select) = match body {
                Expr::UnsafeIndex(_, m, i) => (m, i, Expr::UnsafeIndex as fn(_, _, _) -> _),
                Expr::SafeIndex(_, m, i) => (m, i, Expr::SafeIndex as fn(_, _, _) -> _),
                _ => return None,
            };
            if indices.len() != 1 {
                return None;
            }
            let (entries, axis) = matrix.as_ref().clone().unwrap_matrix_unchecked()?;
            let sets = entries
                .into_iter()
                .map(|p| project(Metadata::new(), Moo::new(p)))
                .collect();
            let matrix = Expr::from(AbstractLiteral::Matrix(sets, axis));
            Some(select(Metadata::new(), Moo::new(matrix), indices.clone()))
        })
        .flatten()
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(selected))
}

/// The parts of a partition literal are the sets written inside it.
/// `parts(partition(a,b)) ~~> {{a,b} @ a = b \/ disjoint(a,b)}`.
#[register_rule("Base", 8800, [Parts])]
fn parts_of_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Parts(_, partition) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Some(parts) = literal_parts(partition) {
        let sets = parts
            .iter()
            .map(|p| AbstractLiteral::Set(p.clone()).into())
            .collect();
        return Ok(RuleEffect::pure(project_parts(
            &parts,
            AbstractLiteral::Set(sets).into(),
        )));
    }
    let result: Expr = match partition.as_ref() {
        Expr::Comprehension(_, c)
            if c.kind == conjure_cp::ast::comprehension::ComprehensionKind::Partition =>
        {
            let mut sets = c.as_ref().clone();
            sets.kind = conjure_cp::ast::comprehension::ComprehensionKind::Set;
            Expr::Comprehension(Metadata::new(), Moo::new(sets))
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Partition(parts))),
        ) => Literal::AbstractLiteral(AbstractLiteral::Set(
            parts
                .iter()
                .map(|part| Literal::AbstractLiteral(AbstractLiteral::Set(part.clone())))
                .collect(),
        ))
        .into(),
        _ => return Err(RuleNotApplicable),
    };
    Ok(RuleEffect::pure(result))
}

/// `x = y` for partitions ⟺ `parts(x) = parts(y)`; the existing generic set-equality rule
/// finishes the job once both sides are set-typed. Mirrors Conjure's `partition-eq`.
#[register_rule("Base", 8700, [Eq])]
fn partition_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(_, x, y) = expr else {
        return Err(RuleNotApplicable);
    };
    if !is_partition(x) || !is_partition(y) {
        return Err(RuleNotApplicable);
    }
    // A literal compared with itself can still have overlapping parts.
    if x == y
        && let Some(parts) = literal_parts(x)
        && parts.iter().flatten().all(Expr::is_safe_resolving_lettings)
        && let Some(valid) = parts_guard(&parts)
    {
        return Ok(RuleEffect::pure(valid));
    }
    Ok(RuleEffect::pure(Expr::Eq(
        Metadata::new(),
        Moo::new(Expr::Parts(Metadata::new(), x.clone())),
        Moo::new(Expr::Parts(Metadata::new(), y.clone())),
    )))
}

/// `x != y` for partitions ⟺ `parts(x) != parts(y)`. Mirrors Conjure's `partition-neq`.
#[register_rule("Base", 8700, [Neq])]
fn partition_neq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Neq(_, x, y) = expr else {
        return Err(RuleNotApplicable);
    };
    if !is_partition(x) || !is_partition(y) {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expr::Neq(
        Metadata::new(),
        Moo::new(Expr::Parts(Metadata::new(), x.clone())),
        Moo::new(Expr::Parts(Metadata::new(), y.clone())),
    )))
}

/// `|p| = |participants(p)|`. Mirrors Conjure's `partition-card`.
#[register_rule("Base", 8700, [Card])]
fn partition_card(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Card(_, collection) = expr else {
        return Err(RuleNotApplicable);
    };
    if !is_partition(collection) {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expr::Card(
        Metadata::new(),
        Moo::new(Expr::Participants(Metadata::new(), collection.clone())),
    )))
}

/// A decision partition covers its entire declared universe.
/// `participants(p) ~~> {false,true}` for `p : partition from bool`.
#[register_rule("Base", 8800, [Participants])]
fn partition_participants(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Participants(_, p) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Some(Literal::AbstractLiteral(AbstractLiteral::Partition(parts))) = eval_constant(p) {
        let values = parts.into_iter().flatten().collect();
        return Ok(RuleEffect::pure(
            Literal::AbstractLiteral(AbstractLiteral::Set(values)).into(),
        ));
    }
    if let Some(parts) = literal_parts(p) {
        let values = AbstractLiteral::Set(parts.iter().flatten().cloned().collect());
        return Ok(RuleEffect::pure(project_parts(&parts, values.into())));
    }
    let Expr::Atomic(_, Atom::Reference(reference)) = p.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let Ok(conjure_cp::ast::ResolvedReference::Decision(_)) = reference.resolve() else {
        return Err(RuleNotApplicable);
    };
    let (_, domain) = p
        .domain_of()
        .and_then(|d| d.as_partition())
        .ok_or(RuleNotApplicable)?;
    let values = domain.values().map_err(|_| RuleNotApplicable)?.collect();
    Ok(RuleEffect::pure(
        Literal::AbstractLiteral(AbstractLiteral::Set(values)).into(),
    ))
}

/// `x in party(y,p) ~~> together({x,y},p)`.
/// `x in p` ⟺ `x in parts(p)`: `x` is checked against the partition's parts directly. Mirrors
/// Conjure's `partition-in`.
#[register_rule("Base", 8700, [In])]
fn partition_in(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, x, p) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Expr::Party(_, y, partition) = p.as_ref() {
        let pair = AbstractLiteral::Set(vec![x.as_ref().clone(), y.as_ref().clone()]);
        return Ok(RuleEffect::pure(Expr::Together(
            Metadata::new(),
            Moo::new(pair.into()),
            partition.clone(),
        )));
    }
    if !is_partition(p) {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expr::In(
        Metadata::new(),
        x.clone(),
        Moo::new(Expr::Parts(Metadata::new(), p.clone())),
    )))
}

/// Test whether some member of a collection satisfies the guard.
fn any_member(scope: &SymbolTable, collection: Expr, guard: impl FnOnce(Expr) -> Expr) -> Expr {
    let mut parent = scope.clone();
    let name = parent.gen_sym();
    let symbols = SymbolTablePtr::new();
    *symbols.write() = parent;
    let mut builder =
        ComprehensionBuilder::new(symbols).expression_generator(name.clone(), collection);
    let member = super::common::quantified_ref(&builder.generator_symboltable(), &name);
    let mut comp = builder.guard(guard(member)).with_return_value(true.into());
    comp.skip_operator = Some(ACOperatorKind::Or);
    ACOperatorKind::Or.as_expression(Expr::Comprehension(Metadata::new(), Moo::new(comp)))
}

/// Check for a part containing every selected element. Both predicates require all elements to participate.
/// `together(s, partition(a,b)) ~~> {s subsetEq a \/ s subsetEq b @ valid(partition(a,b))}`.
#[register_rule("Base", 8700, [Together, Apart])]
fn partition_grouping(expr: &Expr, scope: &SymbolTable) -> ApplicationResult {
    let (Expr::Together(_, elements, partition) | Expr::Apart(_, elements, partition)) = expr
    else {
        return Err(RuleNotApplicable);
    };
    let apart = matches!(expr, Expr::Apart(..));
    if let Some(parts) = literal_parts(partition) {
        let subset = |values| {
            let part = Expr::from(AbstractLiteral::Set(values));
            essence_expr!(&elements subsetEq &part)
        };
        let tests = parts.iter().cloned().map(subset).collect::<Vec<_>>();
        let same = ACOperatorKind::Or.as_expression(into_matrix_expr![tests]);
        let test = if apart {
            let covered = subset(parts.iter().flatten().cloned().collect());
            essence_expr!(r"&covered /\ !(&same)")
        } else {
            same
        };
        return Ok(RuleEffect::pure(project_parts(&parts, test)));
    }
    let set = |values| Literal::AbstractLiteral(AbstractLiteral::Set(values));
    let (parts, covered) =
        if let Some(Literal::AbstractLiteral(AbstractLiteral::Partition(parts))) =
            eval_constant(partition)
        {
            let participants = parts.iter().flatten().cloned().collect();
            let parts = set(parts.into_iter().map(set).collect()).into();
            (
                parts,
                Expr::SubsetEq(
                    Metadata::new(),
                    elements.clone(),
                    Moo::new(Expr::from(set(participants))),
                ),
            )
        } else {
            let (_, inner) = partition
                .domain_of()
                .and_then(|domain| domain.as_partition())
                .ok_or(RuleNotApplicable)?;
            let outside = |element| {
                Expr::Not(
                    Metadata::new(),
                    Moo::new(Expr::InDomain(Metadata::new(), Moo::new(element), inner)),
                )
            };
            let covered = Expr::Not(
                Metadata::new(),
                Moo::new(any_member(scope, elements.as_ref().clone(), outside)),
            );
            (Expr::Parts(Metadata::new(), partition.clone()), covered)
        };
    let same_part = any_member(scope, parts, |part| {
        Expr::SubsetEq(Metadata::new(), elements.clone(), Moo::new(part))
    });
    let test = if apart {
        Expr::And(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![
                covered,
                Expr::Not(Metadata::new(), Moo::new(same_part))
            ]),
        )
    } else {
        same_part
    };
    Ok(RuleEffect::pure(test))
}

/// Partition generators bind whole parts, as in a membership test.
/// `[e | s <- p] ~~> [e | s : partDomain(p), s in p]`.
#[register_rule("Base", 8600, [Comprehension])]
fn partition_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    crate::passes::comprehensions::membership::lower_guarded_membership_generator(
        expr,
        is_partition,
        |p| {
            if let Some(parts) = literal_parts(p) {
                return parts_guard(&parts);
            }
            // An inline source has no enclosing expression to expand it first.
            (!p.is_safe_resolving_lettings()).then(|| essence_expr!(&p = &p))
        },
    )
}

/// Iterate over each participant by visiting every element of every part.
/// `[f(j) | j <- participants(p)] ~~> [f(j) | i <- parts(p), j <- i]`.
#[register_rule("Base", 8700, [Comprehension])]
fn expand_participants_comprehension_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some((index, old_ptr, partition)) = comprehension
        .matching_generators(|source| match source {
            Expr::Participants(_, partition) => Some(partition.as_ref().clone()),
            _ => None,
        })
        .next()
    else {
        return Err(RuleNotApplicable);
    };

    let mut comprehension = comprehension.as_ref().clone();
    comprehension.symbols = comprehension.symbols.detach();

    let parts_expr = Expr::Parts(Metadata::new(), Moo::new(partition));
    let i_ptr = DeclarationPtr::new_quantified_expr(Name::user("i"), parts_expr);
    comprehension.symbols.write().update_insert(i_ptr.clone());
    let i_ref = Expr::from(Reference::new(i_ptr.clone()));

    let j_ptr = DeclarationPtr::new_quantified_expr(old_ptr.name().clone(), i_ref);
    comprehension.symbols.write().update_insert(j_ptr.clone());
    let j_ref = Expr::from(Reference::new(j_ptr.clone()));

    comprehension.return_expression =
        replace_reference(comprehension.return_expression, &old_ptr, &j_ref);
    let mut new_qualifiers = Vec::with_capacity(comprehension.qualifiers.len() + 1);
    for (i, qualifier) in comprehension.qualifiers.into_iter().enumerate() {
        if i == index {
            new_qualifiers.push(ComprehensionQualifier::ExpressionGenerator { ptr: i_ptr.clone() });
            new_qualifiers.push(ComprehensionQualifier::ExpressionGenerator { ptr: j_ptr.clone() });
        } else {
            new_qualifiers
                .push(qualifier.transform_bi(&|e: Expr| replace_reference(e, &old_ptr, &j_ref)));
        }
    }
    comprehension.qualifiers = new_qualifiers;

    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(comprehension),
    )))
}

/// `j <- party(wanted, p)` ⟺ `i <- parts(p), wanted in i, j <- i`: find the part containing
/// `wanted`, then iterate its elements.
#[register_rule("Base", 8700, [Comprehension])]
fn expand_party_comprehension_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some((index, old_ptr, (wanted, partition))) = comprehension
        .matching_generators(|source| match source {
            Expr::Party(_, wanted, partition) => {
                Some((wanted.as_ref().clone(), partition.as_ref().clone()))
            }
            _ => None,
        })
        .next()
    else {
        return Err(RuleNotApplicable);
    };

    let mut comprehension = comprehension.as_ref().clone();
    comprehension.symbols = comprehension.symbols.detach();

    let parts_expr = Expr::Parts(Metadata::new(), Moo::new(partition));
    let i_ptr = DeclarationPtr::new_quantified_expr(Name::user("i"), parts_expr);
    comprehension.symbols.write().update_insert(i_ptr.clone());
    let i_ref = Expr::from(Reference::new(i_ptr.clone()));

    let membership = Expr::In(Metadata::new(), Moo::new(wanted), Moo::new(i_ref.clone()));

    let j_ptr = DeclarationPtr::new_quantified_expr(old_ptr.name().clone(), i_ref);
    comprehension.symbols.write().update_insert(j_ptr.clone());
    let j_ref = Expr::from(Reference::new(j_ptr.clone()));

    comprehension.return_expression =
        replace_reference(comprehension.return_expression, &old_ptr, &j_ref);
    let mut new_qualifiers = Vec::with_capacity(comprehension.qualifiers.len() + 2);
    for (i, qualifier) in comprehension.qualifiers.into_iter().enumerate() {
        if i == index {
            new_qualifiers.push(ComprehensionQualifier::ExpressionGenerator { ptr: i_ptr.clone() });
            new_qualifiers.push(ComprehensionQualifier::Condition(membership.clone()));
            new_qualifiers.push(ComprehensionQualifier::ExpressionGenerator { ptr: j_ptr.clone() });
        } else {
            new_qualifiers
                .push(qualifier.transform_bi(&|e: Expr| replace_reference(e, &old_ptr, &j_ref)));
        }
    }
    comprehension.qualifiers = new_qualifiers;

    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(comprehension),
    )))
}

fn replace_reference(expr: Expr, old_ptr: &DeclarationPtr, replacement: &Expr) -> Expr {
    expr.transform(&|candidate| match candidate {
        Expr::Atomic(_, Atom::Reference(reference)) if reference.ptr() == old_ptr => {
            replacement.clone()
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{
        AbstractLiteral, Domain, DomainPtr, Literal, Name, PartitionAttr, Range,
    };
    use conjure_cp::{domain_int, range};

    fn partition_ref(name: &str) -> Expr {
        let attr = PartitionAttr {
            representation: None,
            num_parts: Range::Single(2),
            part_len: Range::Single(3),
            is_regular: true,
        };
        let dom: DomainPtr = Domain::partition(attr, domain_int!(1..6));
        let decl = DeclarationPtr::new_find(Name::user(name), dom);
        Expr::from(Reference::new(decl))
    }

    #[test]
    fn ground_partition_domain_reports_partition_return_type() {
        assert!(is_partition(&partition_ref("x")));
    }

    #[test]
    fn partition_in_lifts_membership_onto_parts() {
        let lit = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(vec![
                Literal::Int(1),
                Literal::Int(2),
                Literal::Int(3),
            ]))),
        );
        let in_expr = Expr::In(Metadata::new(), Moo::new(lit), Moo::new(partition_ref("x")));
        let result =
            partition_in(&in_expr, &SymbolTable::new()).expect("should lift membership onto parts");
        assert!(matches!(
            result.new_expression,
            Expr::In(_, _, parts) if matches!(*parts, Expr::Parts(_, _))
        ));
    }

    #[test]
    fn partition_eq_lifts_equality_onto_parts() {
        let eq_expr = Expr::Eq(
            Metadata::new(),
            Moo::new(partition_ref("x")),
            Moo::new(partition_ref("y")),
        );
        let result =
            partition_eq(&eq_expr, &SymbolTable::new()).expect("should lift equality onto parts");
        assert!(matches!(
            result.new_expression,
            Expr::Eq(_, a, b) if matches!(*a, Expr::Parts(_, _)) && matches!(*b, Expr::Parts(_, _))
        ));
    }

    #[test]
    fn partition_card_lifts_onto_participants() {
        let card_expr = Expr::Card(Metadata::new(), Moo::new(partition_ref("x")));
        let result = partition_card(&card_expr, &SymbolTable::new())
            .expect("should lift cardinality onto participants");
        assert!(matches!(
            result.new_expression,
            Expr::Card(_, p) if matches!(*p, Expr::Participants(_, _))
        ));
    }

    #[test]
    fn non_partition_eq_is_not_applicable() {
        let x = Expr::Atomic(Metadata::new(), Atom::Literal(Literal::Int(1)));
        let y = Expr::Atomic(Metadata::new(), Atom::Literal(Literal::Int(2)));
        let eq_expr = Expr::Eq(Metadata::new(), Moo::new(x), Moo::new(y));
        assert!(matches!(
            partition_eq(&eq_expr, &SymbolTable::new()),
            Err(RuleNotApplicable)
        ));
    }
}
