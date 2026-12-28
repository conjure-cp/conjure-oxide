use conjure_cp::ast::{Expression as Expr, Literal, Metadata, SymbolTable, eval_constant, matrix};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Turn an index into a flattened matrix expression directly into the fully qualified index.
///
/// `flatten(m)[2] ~~> m[false,4]` for axes `[bool,int(-1,4)]`.
/// `flatten(1,m)[2,j] ~~> m[false,4,j]` when we merge just the first two axes.
#[register_rule("Base", 8001, [SafeIndex, UnsafeIndex])]
fn indexed_flatten_matrix(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (subject, index) = match expr {
        Expr::SafeIndex(_, subj, idx) | Expr::UnsafeIndex(_, subj, idx) => (subj, idx),
        _ => return Err(RuleNotApplicable),
    };
    let (depth, matrix) = subject
        .with_resolved(|body| match body {
            Expr::Flatten(_, n, matrix) => Some((n.clone(), matrix.clone())),
            _ => None,
        })
        .flatten()
        .ok_or(RuleNotApplicable)?;

    let axes = matrix::bound_index_domains_of_expr(&matrix).ok_or(RuleNotApplicable)?;
    let merged = match depth.as_deref().map(eval_constant) {
        None => axes.len(),
        Some(Some(Literal::Int(0))) => {
            // No axes are merged. The first index keeps its original labels.
            return Ok(RuleEffect::pure(Expr::UnsafeIndex(
                Metadata::new(),
                matrix,
                index.clone(),
            )));
        }
        Some(Some(Literal::Int(n))) if n > 0 => n as usize + 1,
        _ => return Err(RuleNotApplicable),
    };
    let Some((first, tail)) = index.split_first() else {
        return Err(RuleNotApplicable);
    };
    if merged + tail.len() != axes.len() {
        return Err(RuleNotApplicable);
    }
    let Some(Literal::Int(position)) = eval_constant(first) else {
        return Err(RuleNotApplicable);
    };
    let labels =
        matrix::flat_index_to_full_index(&axes[..merged], position).ok_or(RuleNotApplicable)?;
    let coords = labels
        .into_iter()
        .map(Expr::from)
        .chain(tail.iter().cloned())
        .collect();
    Ok(RuleEffect::pure(Expr::UnsafeIndex(
        Metadata::new(),
        matrix,
        coords,
    )))
}
