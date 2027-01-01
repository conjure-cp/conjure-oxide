//! Select native encodings beneath asserted conjunctions without flattening the worklist.
use conjure_cp::ast::{
    AbstractLiteral, Expression as Expr, Metadata, Moo, SatEncodingDecision, SymbolTable,
};
use conjure_cp::rule_engine::{ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect};

/// Collect ready assertions together. Rebuilding the root for each conjunct
/// copies the remaining model into the expression arena.
pub(super) fn select_asserted(
    expr: &Expr,
    select: impl Fn(&Expr) -> Option<SatEncodingDecision>,
) -> ApplicationResult {
    let Expr::Root(_, children) = expr else {
        return Err(RuleNotApplicable);
    };
    let mut decisions = Vec::new();
    let mut updated = Vec::new();
    let mut start = 0;
    for (index, child) in children.iter().enumerate() {
        if let Some(replacement) = select_conjunct(child, &select, &mut decisions) {
            updated.extend_from_slice(&children[start..index]);
            if replacement != true.into() {
                updated.push(replacement);
            }
            start = index + 1;
        }
    }
    if decisions.is_empty() {
        return Err(RuleNotApplicable);
    }
    updated.extend_from_slice(&children[start..]);
    Ok(RuleEffect::sat(
        Expr::Root(Metadata::new(), updated),
        decisions,
        SymbolTable::new(),
    ))
}

fn select_conjunct(
    expr: &Expr,
    select: &impl Fn(&Expr) -> Option<SatEncodingDecision>,
    decisions: &mut Vec<SatEncodingDecision>,
) -> Option<Expr> {
    if let Some(decision) = select(expr) {
        decisions.push(decision);
        return Some(true.into());
    }
    let Expr::And(metadata, inner) = expr else {
        return None;
    };
    let Expr::AbstractLiteral(matrix_metadata, AbstractLiteral::Matrix(entries, domain)) =
        inner.as_ref()
    else {
        return None;
    };
    let mut updated = None;
    for (index, entry) in entries.iter().enumerate() {
        if let Some(replacement) = select_conjunct(entry, select, decisions) {
            // Retain index labels even when only some children are ready.
            updated.get_or_insert_with(|| entries.clone())[index] = replacement;
        }
    }
    let inner = Expr::AbstractLiteral(
        matrix_metadata.clone(),
        AbstractLiteral::Matrix(updated?, domain.clone()),
    );
    Some(Expr::And(metadata.clone(), Moo::new(inner)))
}
