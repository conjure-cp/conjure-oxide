//! Grouping predicates for partitions that store a part number for each participant.

use super::{PartitionOccurrence, PartitionPacked, common};
use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, Reference, SymbolTable,
    eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Read the number of active labels directly.
/// `|parts(p)| ~~> numParts(p)` for occurrence and packed partitions.
#[register_rule("Base", 8800, [Card])]
fn partition_part_count(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Card(_, collection) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Parts(_, partition) = collection.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(_, Atom::Reference(p)) = partition.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let count = if let Some(repr) = p.get_repr_as::<PartitionPacked>() {
        repr.num_parts_decl.clone()
    } else if let Some(repr) = p.get_repr_as::<PartitionOccurrence>() {
        repr.num_parts_decl.clone()
    } else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(Reference::new(count).into()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Grouping {
    Together,
    Apart,
    WholePart,
}

/// Compare the selected participants' part numbers.
/// `s in parts(p) ~~> s != {} /\ (exists k . s = {x | label(x) = k})`.
#[register_rule("Base", 8800, [Apart, Together, In])]
fn partition_grouping_by_part_number(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (selected, p, test) = match expr {
        Expr::Together(_, s, p) => (s, p, Grouping::Together),
        Expr::Apart(_, s, p) => (s, p, Grouping::Apart),
        Expr::In(_, s, collection) => {
            let Expr::Parts(_, p) = collection.as_ref() else {
                return Err(RuleNotApplicable);
            };
            (s, p, Grouping::WholePart)
        }
        _ => return Err(RuleNotApplicable),
    };
    let Expr::Atomic(_, Atom::Reference(p)) = p.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let result = if let Some(repr) = p.get_repr_as::<PartitionPacked>() {
        grouping(selected, test, &repr.elements, repr.max_num_parts, |i| {
            repr.part_number_expr(i)
        })
    } else if let Some(repr) = p.get_repr_as::<PartitionOccurrence>() {
        let participants: Vec<_> = repr
            .inner_domain
            .values()
            .map_err(|_| RuleNotApplicable)?
            .collect();
        let which_part = Reference::new(repr.which_part_decl.clone()).into();
        grouping(selected, test, &participants, repr.max_num_parts, |i| {
            common::index1(&which_part, &Expr::from(participants[i].clone()))
        })
    } else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(result))
}

/// Check coverage and whether one part contains the whole selection.
fn grouping(
    selected: &Expr,
    test: Grouping,
    participants: &[Literal],
    max_parts: i32,
    label: impl Fn(usize) -> Expr,
) -> Expr {
    let md = Metadata::new();
    let apart = test == Grouping::Apart;
    let negate_if_apart = |test| {
        if apart {
            Expr::Not(md.clone(), Moo::new(test))
        } else {
            test
        }
    };
    if test != Grouping::WholePart
        && let Some(Literal::AbstractLiteral(AbstractLiteral::Set(values))) =
            eval_constant(selected)
    {
        let mut labels = Vec::new();
        for value in values {
            let Some(i) = participants.iter().position(|p| p.essence_eq(&value)) else {
                return false.into();
            };
            labels.push(label(i));
        }
        let Some((first, rest)) = labels.split_first() else {
            return (apart == participants.is_empty()).into();
        };
        let comparisons: Vec<_> = rest.iter().map(|other| common::eq(first, other)).collect();
        return negate_if_apart(Expr::And(
            md.clone(),
            Moo::new(conjure_cp::into_matrix_expr![comparisons]),
        ));
    }

    if participants.is_empty() {
        return if apart {
            common::eq(&Expr::Card(md, Moo::new(selected.clone())), &0.into())
        } else {
            false.into()
        };
    }

    let carrier = Literal::AbstractLiteral(AbstractLiteral::Set(participants.to_vec()));
    let covered = Expr::SubsetEq(
        md.clone(),
        Moo::new(selected.clone()),
        Moo::new(carrier.into()),
    );
    let members: Vec<_> = participants
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let member = Expr::In(
                md.clone(),
                Moo::new(value.clone().into()),
                Moo::new(selected.clone()),
            );
            (member, label(i))
        })
        .collect();
    // An unused label denotes the empty set, which is never a part.
    let covered = if test == Grouping::WholePart {
        let present: Vec<_> = members.iter().map(|(member, _)| member.clone()).collect();
        let nonempty = Expr::Or(md.clone(), Moo::new(conjure_cp::into_matrix_expr![present]));
        Expr::And(
            md.clone(),
            Moo::new(conjure_cp::matrix_expr![covered, nonempty]),
        )
    } else {
        covered
    };
    let mut candidates = Vec::new();
    for k in 1..=max_parts {
        let constraints: Vec<_> = members
            .iter()
            .map(|(member, part)| {
                let has_label = common::eq(part, &k.into());
                if test == Grouping::WholePart {
                    common::eq(member, &has_label)
                } else {
                    common::implies(member.clone(), has_label)
                }
            })
            .collect();
        candidates.push(Expr::And(
            md.clone(),
            Moo::new(conjure_cp::into_matrix_expr![constraints]),
        ));
    }
    let same_part = Expr::Or(
        md.clone(),
        Moo::new(conjure_cp::into_matrix_expr![candidates]),
    );
    Expr::And(
        md.clone(),
        Moo::new(conjure_cp::matrix_expr![
            covered,
            negate_if_apart(same_part)
        ]),
    )
}
