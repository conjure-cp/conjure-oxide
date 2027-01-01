use crate::types::set::explicit::SetExplicit;
use conjure_cp::ast::{Atom, Expression as Expr, Metadata, Moo, Reference, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{into_matrix_expr, matrix_expr};

fn singleton_reference(expr: &Expr) -> Option<&Reference> {
    let [Expr::Atomic(_, Atom::Reference(reference))] = expr.unwrap_list_ref()? else {
        return None;
    };
    Some(reference)
}

/// `[slot1] < [slot2] ~~> bits(slot1) < bits(slot2)` for adjacent slots
/// with the same finite domain and no scalar comparison. Test equality
/// to each value, greatest first. Exactly one bit is set, so the least
/// member has its bit at the end and sorts first. Only enumerate when
/// comparing actual slots, never when probing a representation.
#[register_rule("ReprGeneral", 9500, [LexLt, LexLeq])]
fn order_compound_slots(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::LexLt(_, lhs, rhs) | Expr::LexLeq(_, lhs, rhs) => (lhs, rhs),
        _ => return Err(RuleNotApplicable),
    };
    let a = singleton_reference(lhs).ok_or(RuleNotApplicable)?;
    let b = singleton_reference(rhs).ok_or(RuleNotApplicable)?;
    let domain = a.domain().ok_or(RuleNotApplicable)?;
    if !domain
        .as_ground()
        .is_some_and(SetExplicit::orders_by_equality)
        || b.domain().as_ref() != Some(&domain)
    {
        return Err(RuleNotApplicable);
    }

    let mut members: Vec<_> = domain.values().map_err(|_| RuleNotApplicable)?.collect();
    members.sort_unstable_by(|a, b| b.essence_cmp(a));
    let bits = |value: &Reference| {
        let value = Moo::new(Expr::from(value.clone()));
        let entries = members
            .iter()
            .map(|item| {
                let equal = Expr::Eq(
                    Metadata::new(),
                    Moo::new(item.clone().into()),
                    value.clone(),
                );
                Expr::ToInt(Metadata::new(), Moo::new(equal))
            })
            .collect::<Vec<_>>();
        Moo::new(into_matrix_expr!(entries))
    };
    let cmp = if matches!(expr, Expr::LexLt(..)) {
        Expr::LexLt
    } else {
        Expr::LexLeq
    };
    Ok(RuleEffect::pure(cmp(Metadata::new(), bits(a), bits(b))))
}

/// Compare explicit-set values through their concrete representation.
///
/// Outer explicit-set structural constraints compare adjacent inner values as singleton matrices.
/// Once matrix indexing exposes those values as represented set references, expand the comparison
/// to marker-first lexicographic ordering followed by the represented element matrices. This is the
/// same vertical lowering Conjure applies for explicit-over-explicit sets.
#[register_rule("ReprGeneral", 9500, [LexLt, LexLeq])]
fn lex_explicit_sets(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::LexLt(_, lhs, rhs) | Expr::LexLeq(_, lhs, rhs) => (lhs, rhs),
        _ => return Err(RuleNotApplicable),
    };

    let lhs_reference = singleton_reference(lhs).ok_or(RuleNotApplicable)?;
    let rhs_reference = singleton_reference(rhs).ok_or(RuleNotApplicable)?;
    let lhs_repr = lhs_reference
        .get_repr_as::<SetExplicit>()
        .ok_or(RuleNotApplicable)?;
    let rhs_repr = rhs_reference
        .get_repr_as::<SetExplicit>()
        .ok_or(RuleNotApplicable)?;

    let lhs_size = lhs_repr.cardinality_expr();
    let rhs_size = rhs_repr.cardinality_expr();
    let (_, lhs_max) = lhs_repr.cardinality;
    let (_, rhs_max) = rhs_repr.cardinality;
    let lhs_values = into_matrix_expr!(
        (1..=lhs_max)
            .map(|index| lhs_repr.slot_expr(index))
            .collect()
    );
    let rhs_values = into_matrix_expr!(
        (1..=rhs_max)
            .map(|index| rhs_repr.slot_expr(index))
            .collect()
    );
    let compare_values = match expr {
        Expr::LexLt(..) => Expr::LexLt(Metadata::new(), Moo::new(lhs_values), Moo::new(rhs_values)),
        Expr::LexLeq(..) => {
            Expr::LexLeq(Metadata::new(), Moo::new(lhs_values), Moo::new(rhs_values))
        }
        _ => conjure_cp::bug!("expected LexLt or LexLeq for set ordering"),
    };

    Ok(RuleEffect::pure(Expr::Or(
        Metadata::new(),
        Moo::new(matrix_expr![
            Expr::Lt(
                Metadata::new(),
                Moo::new(lhs_size.clone()),
                Moo::new(rhs_size.clone())
            ),
            Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![
                    Expr::Eq(Metadata::new(), Moo::new(lhs_size), Moo::new(rhs_size)),
                    compare_values,
                ])
            )
        ]),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{Domain, SetAttr};
    use conjure_cp::representation::ReprRule;
    use conjure_cp::{domain_int, matrix_expr, range};
    use uniplate::Uniplate;

    #[test]
    fn explicit_set_lex_order_uses_marker_then_values() {
        let domain = Domain::set(SetAttr::new_max_size(2), domain_int!(1..2));
        let mut symbols = SymbolTable::new();
        let mut lhs_declaration = symbols.gen_find(&domain);
        let mut rhs_declaration = symbols.gen_find(&domain);
        SetExplicit::init_for(&mut lhs_declaration).unwrap();
        SetExplicit::init_for(&mut rhs_declaration).unwrap();

        let mut lhs = Reference::new(lhs_declaration);
        let mut rhs = Reference::new(rhs_declaration);
        let _ = lhs.select_repr::<SetExplicit>().unwrap();
        let _ = rhs.select_repr::<SetExplicit>().unwrap();
        let comparison = Expr::LexLt(
            Metadata::new(),
            Moo::new(matrix_expr![Expr::from(lhs)]),
            Moo::new(matrix_expr![Expr::from(rhs)]),
        );

        let rewritten = lex_explicit_sets(&comparison, &symbols)
            .unwrap()
            .new_expression;
        let nodes = rewritten.universe();
        assert!(matches!(rewritten, Expr::Or(..)));
        assert_eq!(
            nodes
                .iter()
                .filter(|node| matches!(node, Expr::Lt(..)))
                .count(),
            1
        );
        assert_eq!(
            nodes
                .iter()
                .filter(|node| matches!(node, Expr::Flatten(..)))
                .count(),
            0
        );
        assert_eq!(
            nodes
                .iter()
                .filter(|node| matches!(node, Expr::LexLt(..)))
                .count(),
            1
        );
    }
}
