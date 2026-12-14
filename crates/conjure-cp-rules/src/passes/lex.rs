use conjure_cp::ast::{Expression as Expr, GroundDomain, Moo, SymbolTable};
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
    // An aliased lookup may have no resolved domain until its guard is exposed.
    // Matrix literals already establish the comparison kind independently of their entries.
    let is_matrix = if lhs.is_matrix_literal() || rhs.is_matrix_literal() {
        true
    } else {
        let domain = [lhs, rhs]
            .into_iter()
            .find_map(|operand| operand.domain_of()?.resolve().ok())
            .ok_or(RuleNotApplicable)?;
        match domain.as_ref() {
            GroundDomain::Bool | GroundDomain::Int(_, _) => return Err(RuleNotApplicable),
            GroundDomain::Matrix(..) => true,
            _ => false,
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
        _ => unreachable!(),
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
