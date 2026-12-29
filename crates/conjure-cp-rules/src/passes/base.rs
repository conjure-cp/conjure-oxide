use conjure_cp::essence_expr;
use conjure_cp::{
    ast::Metadata,
    ast::{Definedness, Expression as Expr, Moo, SymbolTable},
    into_matrix_expr,
    rule_engine::{
        ApplicationError, ApplicationResult, RuleEffect, register_rule, register_rule_set,
    },
};

use ApplicationError::RuleNotApplicable;

register_rule_set!("Base", ());

/// `twice(i) ~~> i + i` for `letting twice(x) be x + x`.
/// Instantiate this occurrence only. Nested calls retain their own
/// definitions and unused arguments introduce no definedness conditions.
#[register_rule("Base", 21100, [LettingApplication])]
fn apply_parameterised_letting(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::LettingApplication(_, call) = expr else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(call.expand_value()))
}

/// `min([2, sum([2147483647,1])]) ~~> 2`. A minimum or threshold
/// only needs a capped total when non-negative terms may overflow.
#[register_rule("Base", 19010, [Min, Eq, Neq, Geq, Gt, Lt, Leq])]
fn saturate_sum(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    expr.saturate_sum()
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// Introduce a variable equal to the least element of the list.
#[register_rule("Base", 6000, [Min])]
fn min_to_var(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    extremum_to_var(expr, symbols)
}

/// Introduce a variable equal to the greatest element of the list.
#[register_rule("Base", 6000, [Max])]
fn max_to_var(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    extremum_to_var(expr, symbols)
}

/// Bound the auxiliary by every element and require it to equal one of them.
fn extremum_to_var(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (Expr::Min(_, list) | Expr::Max(_, list)) = expr else {
        return Err(RuleNotApplicable);
    };
    let elements = list.unwrap_list_cow().ok_or(RuleNotApplicable)?;
    // Top-level bounds would force a caught or excluded partial element to be defined.
    if !matches!(expr.definedness(), Definedness::Total) {
        return Err(RuleNotApplicable);
    }
    let domain = expr.domain_of().ok_or(ApplicationError::DomainError)?;
    let mut symbols = symbols.clone();
    let value = Expr::from(conjure_cp::ast::Reference::new(
        symbols.gen_find_auxiliary(&domain),
    ));
    let mut constraints = Vec::new();
    let mut equalities = Vec::new();
    for element in elements.iter() {
        constraints.push(match expr {
            Expr::Min(..) => essence_expr!(&value <= &element),
            _ => essence_expr!(&value >= &element),
        });
        equalities.push(essence_expr!(&value = &element));
    }
    constraints.push(Expr::Or(
        Metadata::new(),
        Moo::new(into_matrix_expr![equalities]),
    ));
    Ok(RuleEffect::new(value, constraints, symbols))
}
