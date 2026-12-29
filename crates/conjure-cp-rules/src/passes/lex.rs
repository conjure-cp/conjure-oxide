use conjure_cp::ast::{Expression as Expr, GroundDomain, Moo, ReturnType, SymbolTable};
use conjure_cp::matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Compare matrices entry by entry, e.g. `[a,b] < [c,d] ~~> LexLt([a,b], [c,d])`.
/// Wrap other structured operands in singleton lists so each type's ordering rule
/// can compare the whole values, e.g. `(a,b) < (c,d) ~~> LexLt([(a,b)], [(c,d)])`.
#[register_rule("Base", 9100, [Lt, Gt, Leq, Geq])]
fn promote_abstract_cmp_to_lex(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::Lt(_, lhs, rhs)
        | Expr::Gt(_, lhs, rhs)
        | Expr::Leq(_, lhs, rhs)
        | Expr::Geq(_, lhs, rhs) => (lhs, rhs),
        _ => return Err(RuleNotApplicable),
    };
    // Two filtered slices can both have unknown lengths. Their types still
    // tell us to compare them entry by entry.
    let is_matrix = if lhs.is_matrix_literal() || rhs.is_matrix_literal() {
        true
    } else {
        let domain = [lhs, rhs]
            .into_iter()
            .find_map(|operand| operand.domain_of()?.resolve().ok());
        match domain.as_deref() {
            Some(GroundDomain::Bool | GroundDomain::Int(_, _)) => return Err(RuleNotApplicable),
            Some(GroundDomain::Matrix(..)) => true,
            Some(_) => false,
            None => {
                let matrix =
                    |op: &Expr| matches!(op.try_return_type(), Some(ReturnType::Matrix(_)));
                if !matrix(lhs) && !matrix(rhs) {
                    return Err(RuleNotApplicable);
                }
                true
            }
        }
    };

    let wrap = |e: &Moo<Expr>| -> Moo<Expr> {
        if is_matrix {
            e.clone()
        } else {
            Moo::new(matrix_expr![e.as_ref().clone()])
        }
    };
    let new_expr = match expr {
        Expr::Lt(metadata, lhs, rhs) => Expr::LexLt(metadata.clone(), wrap(lhs), wrap(rhs)),
        Expr::Gt(metadata, lhs, rhs) => Expr::LexGt(metadata.clone(), wrap(lhs), wrap(rhs)),
        Expr::Leq(metadata, lhs, rhs) => Expr::LexLeq(metadata.clone(), wrap(lhs), wrap(rhs)),
        Expr::Geq(metadata, lhs, rhs) => Expr::LexGeq(metadata.clone(), wrap(lhs), wrap(rhs)),
        _ => conjure_cp::bug!("expected an ordering comparison"),
    };
    Ok(RuleEffect::pure(new_expr))
}

#[register_rule("Base", 9000, [LexGt, LexGeq])]
fn normalise_lex_gt_geq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    match expr {
        Expr::LexGt(metadata, lhs, rhs) => Ok(RuleEffect::pure(Expr::LexLt(
            metadata.clone(),
            rhs.clone(),
            lhs.clone(),
        ))),
        Expr::LexGeq(metadata, lhs, rhs) => Ok(RuleEffect::pure(Expr::LexLeq(
            metadata.clone(),
            rhs.clone(),
            lhs.clone(),
        ))),
        _ => Err(RuleNotApplicable),
    }
}
