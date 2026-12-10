mod as_set;
pub(crate) mod binary_attrs;
mod common;
mod occurrence;
mod packed;
mod projection;

pub use as_set::RelationAsSet;
pub use occurrence::RelationOccurrence;
pub use packed::RelationPacked;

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
    let Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Relation(rows)))) =
        relation.as_ref()
    else {
        return Err(RuleNotApplicable);
    };
    let tuples = rows
        .iter()
        .map(|row| Literal::from(AbstractLiteral::Tuple(row.clone())))
        .collect();
    let set = Expr::from(Literal::from(AbstractLiteral::Set(tuples)));
    Ok(RuleEffect::pure(Expr::In(
        metadata.clone(),
        member.clone(),
        Moo::new(set),
    )))
}
