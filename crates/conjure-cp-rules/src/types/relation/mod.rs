mod as_set;
pub(crate) mod binary_attrs;
mod common;
mod occurrence;
mod packed;
mod projection;

pub use as_set::RelationAsSet;
pub use occurrence::RelationOccurrence;
pub use packed::RelationPacked;

use crate::shared::utils::{as_eq_or_neq, eq_or_neq};
use conjure_cp::{
    ast::{AbstractLiteral, Atom, Expression as Expr, Literal, Moo, SymbolTable},
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// A literal relation admits exactly the tuples in its set of rows.
#[register_rule("Base", 8700, [In])]
fn membership_in_relation_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(metadata, member, relation) = expr else {
        return Err(RuleNotApplicable);
    };
    let set = relation_literal_as_set(relation).ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(Expr::In(
        metadata.clone(),
        member.clone(),
        Moo::new(set),
    )))
}

/// Compare relation literals as sets of rows.
#[register_rule("Base", 8700, [Eq, Neq])]
fn compare_relation_literals(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs, neq) = as_eq_or_neq(expr)?;
    let lhs = relation_literal_as_set(lhs).ok_or(RuleNotApplicable)?;
    let rhs = relation_literal_as_set(rhs).ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(eq_or_neq(neq, lhs, rhs)))
}

/// View a relation literal as a set of tuples, including rows with decision fields.
fn relation_literal_as_set(relation: &Expr) -> Option<Expr> {
    match relation {
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Relation(rows))),
        ) => {
            let tuples = rows
                .iter()
                .map(|row| Literal::from(AbstractLiteral::Tuple(row.clone())))
                .collect();
            Some(Expr::from(Literal::from(AbstractLiteral::Set(tuples))))
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Relation(rows)) => {
            let tuples = rows
                .iter()
                .map(|row| Expr::from(AbstractLiteral::Tuple(row.clone())))
                .collect();
            Some(Expr::from(AbstractLiteral::Set(tuples)))
        }
        Expr::Atomic(_, Atom::Reference(reference)) => {
            let body = reference.ptr().as_value_letting()?;
            relation_literal_as_set(&body)
        }
        _ => None,
    }
}
