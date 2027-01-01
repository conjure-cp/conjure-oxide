use conjure_cp::ast::{
    Expression as Expr, Metadata, Moo, Reference, ReturnType, SymbolTable, SymbolTablePtr,
    Typeable, ac_operators::ACOperatorKind, comprehension::ComprehensionBuilder,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

use crate::types::set::defer_set_lowering;

/// Include extrema here without giving them a universal identity in the AC rules.
pub(super) fn operand(expr: &Expr) -> Option<(ACOperatorKind, &Expr)> {
    Some(match expr {
        Expr::And(_, input) => (ACOperatorKind::And, input),
        Expr::Or(_, input) => (ACOperatorKind::Or, input),
        Expr::Sum(_, input) => (ACOperatorKind::Sum, input),
        Expr::Product(_, input) => (ACOperatorKind::Product, input),
        Expr::Min(_, input) => (ACOperatorKind::Min, input),
        Expr::Max(_, input) => (ACOperatorKind::Max, input),
        _ => return None,
    })
}

/// For a safe index into a Z3 array of native sets, iterate over the members.
/// `|m[i]| ~~> sum([1 | x <- m[i]])` and `min(m[i]) ~~> min([x | x <- m[i]])`.
/// There is no further representation to supply the cardinality or extrema.
#[register_rule("Smt", 8900, [Card, Sum, Product, Min, Max, And, Or])]
fn aggregate_indexed_set(expr: &Expr, scope: &SymbolTable) -> ApplicationResult {
    let (op, source) = match expr {
        Expr::Card(_, set) => (ACOperatorKind::Sum, set.as_ref()),
        _ => operand(expr).ok_or(RuleNotApplicable)?,
    };
    if !matches!(source, Expr::SafeIndex(..))
        || !matches!(source.return_type(), ReturnType::Set(_))
        || !source.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    over_members(scope, source, op, |member| {
        if matches!(expr, Expr::Card(..)) {
            1.into()
        } else {
            member
        }
    })
}

/// For sets and multisets, use the same generator as an explicit comprehension.
/// `sum(s) ~~> sum([i | i <- s])` and `and(b) ~~> and([v | v <- b])`.
/// Each multiset occurrence contributes separately.
#[register_rule("Base", 8900, [Sum, Product, Min, Max, And, Or])]
fn aggregate_collection(expr: &Expr, scope: &SymbolTable) -> ApplicationResult {
    let (op, source) = operand(expr).ok_or(RuleNotApplicable)?;
    if source.is_matrix_literal()
        || matches!(source, Expr::Comprehension(_, comp) if comp.kind.is_matrix())
    {
        return Err(RuleNotApplicable);
    }
    let ty = source.return_type();
    let (ReturnType::Set(inner) | ReturnType::MSet(inner) | ReturnType::Sequence(inner)) = &ty
    else {
        return Err(RuleNotApplicable);
    };
    if **inner != ReturnType::Unknown && **inner != expr.return_type() {
        return Err(RuleNotApplicable);
    }
    if let Some(result) = super::expansion::aggregate_entries(op, source, scope) {
        return Ok(result);
    }
    // A sequence generator yields (position, value) pairs. Only sets and
    // multisets bind the element itself. Let partial sources expose their guard.
    if matches!(ty, ReturnType::Sequence(_))
        || matches!(source, Expr::Comprehension(..))
        || defer_set_lowering(source)
        || !source.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    over_members(scope, source, op, |member| member)
}

/// Build an aggregate with a fresh binding and the operator's own guard semantics.
pub(crate) fn over_members(
    scope: &SymbolTable,
    source: &Expr,
    op: ACOperatorKind,
    term: impl FnOnce(Expr) -> Expr,
) -> ApplicationResult {
    let parent = SymbolTablePtr::new();
    *parent.write() = scope.clone();
    let name = parent.write().gen_sym();
    let mut builder =
        ComprehensionBuilder::new(parent).expression_generator(name.clone(), source.clone());
    let member = builder
        .generator_symboltable()
        .read()
        .lookup_local(&name)
        .expect("just inserted the expression generator");
    let mut comprehension = builder.with_return_value(term(Reference::new(member).into()));
    comprehension.skip_operator = Some(op);
    Ok(RuleEffect::pure(op.as_expression(Expr::Comprehension(
        Metadata::new(),
        Moo::new(comprehension),
    ))))
}
