use conjure_cp::ast::{Atom, Expression as Expr, Literal, Metadata, SymbolTable, matrix};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Turn an index into a flattened matrix expression directly into the fully qualified index.
///
/// `flatten(m)[2] ~~> m[false,4]` for axes `[bool,int(-1,4)]`.
#[register_rule("Base", 8001, [SafeIndex, UnsafeIndex])]
fn indexed_flatten_matrix(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (subject, index) = match expr {
        Expr::SafeIndex(_, subj, idx) | Expr::UnsafeIndex(_, subj, idx) => (subj, idx),
        _ => return Err(RuleNotApplicable),
    };
    let Expr::Flatten(_, n, matrix) = subject.as_ref() else {
        return Err(RuleNotApplicable);
    };

    if n.is_some() || index.len() != 1 {
        // TODO handle flatten with n dimension option
        return Err(RuleNotApplicable);
    }

    // get the actual number of the index
    let Expr::Atomic(_, Atom::Literal(Literal::Int(index))) = index[0] else {
        return Err(RuleNotApplicable);
    };

    // resolve index domains so that we can enumerate them later
    let index_domains =
        matrix::bound_index_domains_of_expr(matrix.as_ref()).ok_or(RuleNotApplicable)?;
    let labels =
        matrix::flat_index_to_full_index(&index_domains, index).ok_or(RuleNotApplicable)?;
    let coords = labels.into_iter().map(Into::into).collect();
    Ok(RuleEffect::pure(Expr::UnsafeIndex(
        Metadata::new(),
        matrix.clone(),
        coords,
    )))
}
