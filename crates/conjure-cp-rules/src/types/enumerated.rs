//! Represent enum members by their declaration-order indices.
use crate::shared::representation_prelude::*;
use crate::shared::utils::as_eq_or_neq;
use conjure_cp::ast::enumerated::{EnumVariant, EnumeratedType};
use conjure_cp::ast::{
    Domain, GroundDomain, Moo, Range, Reference, ReturnType, Typeable, eval_constant,
};
use conjure_cp::rule_engine::{RuleEffect, register_rule};

register_representation!(
    EnumAsInt("integer")
    struct State<T> {
        pub ty: Moo<EnumeratedType>,
        pub value: T
    }
    fn init(dom: DomainPtr) -> Result<State<DomainPtr>, ReprInitError> {
        let ground = dom.resolve().map_err(|_| ReprInitError::UnsupportedDomain(dom.clone(), EnumAsInt::NAME, "expected a ground enum domain".into()))?;
        let GroundDomain::EnumeratedType(ty, ranges) = ground.as_ref() else {
            return Err(ReprInitError::UnsupportedDomain(dom, EnumAsInt::NAME, "expected an enum domain".into()));
        };
        let Ok(size) = i32::try_from(ty.len()) else {
            return Err(ReprInitError::UnsupportedDomain(dom, EnumAsInt::NAME, "enum type is too large".into()));
        };
        let last = size - 1;
        let ranges = if ranges.is_empty() && size > 0 {
            vec![Range::Bounded(0, last)]
        } else {
            ranges.iter().filter_map(|range| {
                let low = i32::try_from(*range.low().unwrap_or(&0)).ok()?;
                let high = range.high().and_then(|&high| i32::try_from(high).ok()).map_or(last, |high| high.min(last));
                (low <= high).then(|| Range::new(Some(low), Some(high)))
            }).collect()
        };
        Ok(State { ty: ty.clone(), value: Domain::int_ground(ranges) })
    }
    fn structural(_state: &State<DeclarationPtr>) -> Vec<Expression> { vec![] }
    fn down(state: &State<DomainPtr>, value: Literal) -> Result<State<Literal>, ReprDownError> {
        if let Literal::EnumVariant(member) = &value
            && member.ty == state.ty
            && let Ok(index) = i32::try_from(member.variant)
            && state.value.contains(&Literal::Int(index)) == Ok(true)
        {
            return Ok(State { ty: state.ty.clone(), value: Literal::Int(index) });
        }
        Err(ReprDownError::BadValue(value, "expected a member of the enum domain".into()))
    }
    fn up(state: State<Literal>) -> Literal {
        let Literal::Int(value) = state.value else { bug!("expected an integer enum member") };
        Literal::EnumVariant(EnumVariant::new(state.ty, value as u32))
    }
);

/// Lower both sides together to keep enum indices within the same nominal type.
#[register_rule("ReprGeneral", 9400, [Eq, Neq])]
fn enum_equality(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs, neq) = as_eq_or_neq(expr)?;
    let ty = lhs.return_type();
    if !matches!(ty, ReturnType::EnumeratedType(_)) || ty != rhs.return_type() {
        return Err(RuleNotApplicable);
    }

    let ReturnType::EnumeratedType(ty) = ty else {
        return Err(RuleNotApplicable);
    };
    let last = i32::try_from(ty.len()).map_err(|_| RuleNotApplicable)? - 1;
    nominal_equality(lhs, rhs, neq, Some(last))
}

/// Compare members of the same nominal type by their declaration indices.
pub(crate) fn nominal_ranks(a: &Expression, b: &Expression) -> Option<(Expression, Expression)> {
    if let Some(ty @ (ReturnType::EnumeratedType(_) | ReturnType::UnnamedType(_))) =
        a.try_return_type()
    {
        if b.try_return_type().as_ref() != Some(&ty) {
            return None;
        }
        let last = match ty {
            ReturnType::EnumeratedType(t) => Some(i32::try_from(t.len()).ok()? - 1),
            _ => None,
        };
        return Some((nominal_rank(a, last)?, nominal_rank(b, last)?));
    }
    None
}

/// Internal ordering of tuple fields (e.g. the keys of a function)
/// wraps compound fields in singleton lists. Compare the ranks directly
/// or a scalar comparison will be promoted back to the same list.
/// `LexLt([Red], [Blue]) ~~> rank(Red) < rank(Blue)`.
#[register_rule(["SAT", "Smt"], 9400, [LexLt, LexLeq])]
fn nominal_lex_comparison(expr: &Expression, _: &SymbolTable) -> ApplicationResult {
    let (Expression::LexLt(_, lhs, rhs) | Expression::LexLeq(_, lhs, rhs)) = expr else {
        return Err(RuleNotApplicable);
    };
    let left = lhs.unwrap_list_cow().ok_or(RuleNotApplicable)?;
    let right = rhs.unwrap_list_cow().ok_or(RuleNotApplicable)?;
    let ([a], [b]) = (left.as_ref(), right.as_ref()) else {
        return Err(RuleNotApplicable);
    };
    let (a, b) = nominal_ranks(a, b).ok_or(RuleNotApplicable)?;
    let op = if matches!(expr, Expression::LexLt(..)) {
        Expression::Lt
    } else {
        Expression::Leq
    };
    Ok(RuleEffect::pure(op(
        Metadata::new(),
        Moo::new(a),
        Moo::new(b),
    )))
}

/// Translate one enum or unnamed value to its integer representation.
/// Only enums have a last rank for checking predecessor and successor.
/// `succ(x) = y ~~> rank(x) + 1 = rank(y)` subject to rank(x) < last.
pub(crate) fn nominal_rank(expr: &Expression, last: Option<i32>) -> Option<Expression> {
    use crate::types::unnamed::UnnamedAsInt;
    match eval_constant(expr) {
        Some(Literal::EnumVariant(member)) => {
            return Some(i32::try_from(member.variant).ok()?.into());
        }
        Some(Literal::Unnamed(member)) => {
            return Some(i32::try_from(member.value).ok()?.into());
        }
        _ => {}
    }
    expr.with_resolved(|body| match body {
        Expression::Atomic(_, Atom::Reference(reference)) => {
            let rank = if last.is_some() {
                reference.get_repr_as::<EnumAsInt>()?.value.clone()
            } else {
                reference.get_repr_as::<UnnamedAsInt>()?.value.clone()
            };
            Some(Reference::new(rank).into())
        }
        // `[x,y][i] = A ~~> [rank(x),rank(y)][i] = rank(A)`.
        // Keep the index domain and the surrounding definedness condition.
        Expression::SafeIndex(_, matrix, indices) if indices.len() == 1 => {
            let (values, axis) = matrix.as_ref().clone().unwrap_matrix_unchecked()?;
            let ranks = values
                .iter()
                .map(|item| nominal_rank(item, last))
                .collect::<Option<Vec<_>>>()?;
            let matrix = conjure_cp::ast::AbstractLiteral::Matrix(ranks, axis);
            Some(Expression::SafeIndex(
                Metadata::new(),
                Moo::new(matrix.into()),
                indices.clone(),
            ))
        }
        Expression::CatchUndefined(_, x, fallback) => Some(Expression::CatchUndefined(
            Metadata::new(),
            Moo::new(nominal_rank(x, last)?),
            Moo::new(nominal_rank(fallback, last)?),
        )),
        Expression::Pred(_, x) | Expression::Succ(_, x) => {
            let (rank, guard) = match nominal_rank(x, last)? {
                Expression::Bubble(_, value, guard) => (
                    Moo::unwrap_or_clone(value),
                    Some(Moo::unwrap_or_clone(guard)),
                ),
                value => (value, None),
            };
            let last = last?;
            let (next, valid) = if matches!(body, Expression::Pred(..)) {
                (
                    conjure_cp::essence_expr!(&rank - 1),
                    conjure_cp::essence_expr!(&rank > 0),
                )
            } else {
                (
                    conjure_cp::essence_expr!(&rank + 1),
                    conjure_cp::essence_expr!(&rank < &last),
                )
            };
            let valid = if let Some(g) = guard {
                Expression::And(
                    Metadata::new(),
                    Moo::new(conjure_cp::matrix_expr![g, valid]),
                )
            } else {
                valid
            };
            Some(Expression::Bubble(
                Metadata::new(),
                Moo::new(next),
                Moo::new(valid),
            ))
        }
        _ => None,
    })?
}

/// Compare ranks only after checking both operands belong to the same nominal type.
/// Enums have neighbours, whereas unnamed members only support equality.
pub(crate) fn nominal_equality(
    lhs: &Expression,
    rhs: &Expression,
    neq: bool,
    last: Option<i32>,
) -> ApplicationResult {
    let lhs = Moo::new(nominal_rank(lhs, last).ok_or(RuleNotApplicable)?);
    let rhs = Moo::new(nominal_rank(rhs, last).ok_or(RuleNotApplicable)?);
    Ok(RuleEffect::pure(if neq {
        Expression::Neq(Metadata::new(), lhs, rhs)
    } else {
        Expression::Eq(Metadata::new(), lhs, rhs)
    }))
}

#[cfg(test)]
mod tests {
    use conjure_cp::ast::Name;
    use conjure_cp::pipeline::Pipeline;
    use conjure_cp::solutions::SolutionOptions;

    #[test]
    fn solves_set_membership_for_tuples_of_enum_values() {
        let pipeline = Pipeline::new(Default::default()).unwrap();
        let model = pipeline
            .compile(
                "language Essence 1.3
                letting Colour be new type enum {Red, Yellow, Green}
                find x, y : tuple (Colour(Red, Green), Colour)
                such that {x, y} in {{(Red, Yellow), (Green, Red)}}",
                None,
            )
            .unwrap();
        let solutions = pipeline
            .solve(
                model,
                &SolutionOptions {
                    number_of_solutions: 0,
                    ..Default::default()
                },
            )
            .unwrap();
        let x = Name::from("x");
        let y = Name::from("y");
        let mut pairs = solutions
            .iter()
            .map(|solution| (solution[&x].to_string(), solution[&y].to_string()))
            .collect::<Vec<_>>();
        pairs.sort();
        assert_eq!(
            pairs,
            [
                ("(Green,Red)".to_owned(), "(Red,Yellow)".to_owned()),
                ("(Red,Yellow)".to_owned(), "(Green,Red)".to_owned()),
            ]
        );
    }
}
