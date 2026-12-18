//! `PermutationAsFunction`-specific lowering of `Eq`/`Neq` between two permutations (a directly-
//! represented permutation on at least one side; the other side can be another represented
//! permutation, a literal, or any other permutation-typed expression).
//! Points outside a permutation's base are implicitly fixed.

use super::super::PermutationAsFunction;
use crate::shared::utils::as_eq_or_neq;
use crate::types::relation::binary_attrs::quantify;
use conjure_cp::ast::ac_operators::ACOperatorKind;
use conjure_cp::ast::{Atom, DomainPtr, Expression as Expr, Metadata, Moo, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Points to check for a represented permutation, its inverse or a composition.
fn permutation_inner_domain(expr: &Expr) -> Option<DomainPtr> {
    if matches!(expr, Expr::PermInverse(..) | Expr::Compose(..)) {
        return Some(expr.domain_of()?.as_permutation()?.1);
    }
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return None;
    };
    let representation = reference.ptr().get_repr::<PermutationAsFunction>()?;
    Some(representation.inner_domain.clone())
}

/// `p = q` (or `!=`) lowers to `forAll i : innerDomain . image(p, i) = image(q, i)` (negated as a
/// whole for `!=`, rather than existentially quantifying a per-element disequality, since that's
/// the plain logical negation and avoids a second quantify shape).
#[register_rule("Base", 8500, [Eq, Neq])]
fn permutation_as_function_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs, neq) = as_eq_or_neq(expr)?;
    let left = permutation_inner_domain(lhs);
    let right = permutation_inner_domain(rhs);
    if left.is_none() && right.is_none() {
        return Err(RuleNotApplicable);
    }
    // A literal may move points outside the other operand's base.
    let base = |p: &Expr| p.domain_of()?.as_permutation().map(|(_, d)| d);
    let left = left.or_else(|| base(lhs));
    let right = right.or_else(|| base(rhs));
    if let (Some(l), Some(r)) = (&left, &right)
        && l != r
    {
        use conjure_cp::ast::{EssenceValue, EssenceValueSet};
        let points = |d: &DomainPtr| {
            d.values()
                .map(|xs| xs.map(EssenceValue::from).collect::<EssenceValueSet>())
                .map_err(|_| RuleNotApplicable)
        };
        let a = points(l)?;
        let b = points(r)?;
        let pairs = a.union(&b).map(|point| {
            let x = Expr::from(point.as_ref().clone());
            let apply = |p: &Expr, inside: bool| {
                if inside {
                    Expr::Image(Metadata::new(), Moo::new(p.clone()), Moo::new(x.clone()))
                } else {
                    x.clone()
                }
            };
            (apply(lhs, a.contains(point)), apply(rhs, b.contains(point)))
        });
        return Ok(RuleEffect::pure(crate::shared::utils::collect_eq_or_neq(
            neq, pairs,
        )));
    }
    let inner_domain = left.or(right).ok_or(RuleNotApplicable)?;
    let lhs = lhs.clone();
    let rhs = rhs.clone();
    let body = quantify(
        std::slice::from_ref(&inner_domain),
        &["i"],
        ACOperatorKind::And,
        |refs| {
            let i = &refs[0];
            let lhs_image =
                Expr::Image(Metadata::new(), Moo::new(lhs.clone()), Moo::new(i.clone()));
            let rhs_image =
                Expr::Image(Metadata::new(), Moo::new(rhs.clone()), Moo::new(i.clone()));
            Expr::Eq(Metadata::new(), Moo::new(lhs_image), Moo::new(rhs_image))
        },
    );

    let result = if neq {
        Expr::Not(Metadata::new(), Moo::new(body))
    } else {
        body
    };
    Ok(RuleEffect::pure(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{AbstractLiteral, Domain, Literal, PermutationAttr, Range, Reference};
    use conjure_cp::representation::ReprRule;
    use conjure_cp::rule_engine::get_rule_by_name;
    use conjure_cp::{domain_int, range};

    fn permutation_decl() -> conjure_cp::ast::DeclarationPtr {
        let domain = Domain::permutation(
            PermutationAttr::<i32> {
                representation: None,
                num_moved: Range::Unbounded,
            },
            domain_int!(1..3),
        );
        let mut symbols = SymbolTable::new();
        let mut p = symbols.gen_find(&domain);
        <PermutationAsFunction as ReprRule>::init_for(&mut p).unwrap();
        p
    }

    #[test]
    fn eq_between_two_represented_permutations_builds_a_pointwise_forall() {
        let p = permutation_decl();
        let q = permutation_decl();

        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::from(Reference::new(p))),
            Moo::new(Expr::from(Reference::new(q))),
        );

        let rule = get_rule_by_name("permutation_as_function_eq").expect("registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("should lower");
        assert!(matches!(result.new_expression, Expr::And(..)));
    }

    #[test]
    fn neq_wraps_the_forall_in_not() {
        let p = permutation_decl();
        let q = permutation_decl();

        let expr = Expr::Neq(
            Metadata::new(),
            Moo::new(Expr::from(Reference::new(p))),
            Moo::new(Expr::from(Reference::new(q))),
        );

        let rule = get_rule_by_name("permutation_as_function_eq").expect("registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("should lower");
        assert!(matches!(result.new_expression, Expr::Not(..)));
    }

    #[test]
    fn eq_against_a_literal_still_fires_off_the_represented_side() {
        let p = permutation_decl();
        let literal = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Permutation(
                vec![vec![1.into(), 2.into()]],
            ))),
        );

        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::from(Reference::new(p))),
            Moo::new(literal),
        );

        let rule = get_rule_by_name("permutation_as_function_eq").expect("registered");
        assert!(rule.apply(&expr, &SymbolTable::new()).is_ok());
    }

    #[test]
    fn not_applicable_when_neither_side_is_represented() {
        let literal_a = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Permutation(
                vec![],
            ))),
        );
        let literal_b = literal_a.clone();
        let expr = Expr::Eq(Metadata::new(), Moo::new(literal_a), Moo::new(literal_b));

        let rule = get_rule_by_name("permutation_as_function_eq").expect("registered");
        assert!(rule.apply(&expr, &SymbolTable::new()).is_err());
    }
}
