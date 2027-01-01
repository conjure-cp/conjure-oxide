//! Representation-independent horizontal rules for permutations, mirroring Conjure's
//! `Rules/Horizontal/Permutation.hs`. These work purely on expression structure and don't need a
//! representation to have been chosen for their operands yet.

use conjure_cp::ast::{Expression as Expr, Metadata, Moo, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// List the successors in each cycle. Unlisted points are fixed.
/// `image(permutation((1,2)),i) ~~> catchUndefined(image(function(1 --> 2, 2 --> 1),i),i)`.
#[register_rule("Base", 8400, [Image])]
fn image_permutation_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{AbstractLiteral, Atom, Literal};
    let Expr::Image(_, permutation, argument) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Atomic(
        _,
        Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Permutation(cycles))),
    ) = permutation.as_ref()
    else {
        return Err(RuleNotApplicable);
    };
    // A Boolean permutation is either the identity or the swap.
    // A missing Boolean image is false, so catchUndefined cannot
    // recover an unlisted true fixed point from a partial function.
    if argument.try_return_type() == Some(conjure_cp::ast::ReturnType::Bool) {
        return Ok(RuleEffect::pure(
            if cycles.iter().any(|cycle| cycle.len() == 2) {
                Expr::Not(Metadata::new(), argument.clone())
            } else {
                argument.as_ref().clone()
            },
        ));
    }
    let entries: Vec<_> = cycles
        .iter()
        .flat_map(|cycle| {
            cycle
                .iter()
                .cloned()
                .zip(cycle.iter().cycle().skip(1).cloned())
        })
        .collect();
    if entries.is_empty() {
        return Ok(RuleEffect::pure(argument.as_ref().clone()));
    }
    let function = Expr::from(Literal::AbstractLiteral(AbstractLiteral::Function(entries)));
    let image = Expr::Image(Metadata::new(), Moo::new(function), argument.clone());
    Ok(RuleEffect::pure(Expr::CatchUndefined(
        Metadata::new(),
        Moo::new(image),
        argument.clone(),
    )))
}

/// Composition with the identity leaves the other permutation unchanged.
/// `compose(p,permutation()) ~~> p`, `compose(permutation(),p) ~~> p`.
#[register_rule("Base", 8650, [Compose])]
fn compose_identity(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{AbstractLiteral, Literal, eval_constant};
    let Expr::Compose(_, g, h) = expr else {
        return Err(RuleNotApplicable);
    };
    for (candidate, other) in [(g, h), (h, g)] {
        if let Some(Literal::AbstractLiteral(AbstractLiteral::Permutation(cycles))) =
            eval_constant(candidate)
            && cycles.is_empty()
        {
            return Ok(RuleEffect::pure(other.as_ref().clone()));
        }
    }
    Err(RuleNotApplicable)
}

/// Extend each operand of a composition by the identity on the other base.
fn extended_image(p: &Moo<Expr>, x: Moo<Expr>) -> Expr {
    let image = Expr::Image(Metadata::new(), p.clone(), x.clone());
    let Some((_, base)) = p.domain_of().and_then(|d| d.as_permutation()) else {
        return image;
    };
    if !image.is_partial_operation() {
        return image;
    }
    if let Some(point) = conjure_cp::ast::eval_constant(&x)
        && base.contains(&point) == Ok(false)
    {
        return Moo::unwrap_or_clone(x);
    }
    Expr::CatchUndefined(Metadata::new(), Moo::new(image), x)
}

/// `image(compose(g, h), i)` = `image(g, image(h, i))`: composing then applying is the same as
/// applying the second permutation first, then the first. Mirrors Conjure's `rule_Compose_Image`.
#[register_rule("Base", 8600, [Image])]
fn image_of_compose(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Image(_, function, arg) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Compose(_, g, h) = function.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let inner = extended_image(h, arg.clone());
    Ok(RuleEffect::pure(extended_image(g, Moo::new(inner))))
}

/// Count moved points over the combined base, including points moved by only one operand.
/// `|compose(g,h)| ~~> sum([toInt(image(compose(g,h),i) != i) | i : D])`.
/// `|permInverse(p)| ~~> |p|`.
#[register_rule("Base", 8550, [Card])]
fn moved_points(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Card(_, p) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Expr::PermInverse(_, inner) = p.as_ref() {
        return Ok(RuleEffect::pure(Expr::Card(Metadata::new(), inner.clone())));
    }
    if !matches!(p.as_ref(), Expr::Compose(..)) {
        return Err(RuleNotApplicable);
    }
    let (_, domain) = p
        .domain_of()
        .and_then(|d| d.as_permutation())
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(
        crate::types::relation::binary_attrs::quantify(
            &[domain],
            &["i"],
            conjure_cp::ast::ac_operators::ACOperatorKind::Sum,
            |refs| {
                let x = Moo::new(refs[0].clone());
                let image = Expr::Image(Metadata::new(), p.clone(), x.clone());
                let moved = Expr::Neq(Metadata::new(), Moo::new(image), x);
                Expr::ToInt(Metadata::new(), Moo::new(moved))
            },
        ),
    ))
}

/// `permInverse(permInverse(p))` = `p`: inverting twice cancels out.
#[register_rule("Base", 8600, [PermInverse])]
fn perm_inverse_cancellation(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::PermInverse(_, inner) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::PermInverse(_, innermost) = inner.as_ref() else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure((**innermost).clone()))
}

#[cfg(test)]
mod tests {
    use conjure_cp::ast::{Atom, Literal, SymbolTable};
    use conjure_cp::rule_engine::get_rule_by_name;

    use super::*;

    fn int_lit(v: i32) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Literal::Int(v)))
    }

    #[test]
    fn image_of_compose_pushes_the_image_through_both_permutations() {
        let g = int_lit(1);
        let h = int_lit(2);
        let arg = int_lit(3);
        let expr = Expr::Image(
            Metadata::new(),
            Moo::new(Expr::Compose(
                Metadata::new(),
                Moo::new(g.clone()),
                Moo::new(h.clone()),
            )),
            Moo::new(arg.clone()),
        );

        let rule = get_rule_by_name("image_of_compose").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("should push image through compose");

        let expected = Expr::Image(
            Metadata::new(),
            Moo::new(g),
            Moo::new(Expr::Image(Metadata::new(), Moo::new(h), Moo::new(arg))),
        );
        assert_eq!(result.new_expression, expected);
    }

    #[test]
    fn perm_inverse_cancellation_removes_a_double_inversion() {
        let p = int_lit(1);
        let expr = Expr::PermInverse(
            Metadata::new(),
            Moo::new(Expr::PermInverse(Metadata::new(), Moo::new(p.clone()))),
        );

        let rule = get_rule_by_name("perm_inverse_cancellation").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("should cancel the double inversion");

        assert_eq!(result.new_expression, p);
    }
}
