mod cardinality;
mod concat;
mod difference;
mod equals;
mod generator;
mod membership;
mod neq;
mod subset;
mod subseteq;
mod supset;
mod supseteq;
mod union;

use conjure_cp::ast::{Expression, ReturnType, Typeable};

/// Wait for a matrix element to acquire its representation and for a
/// partial projection argument to expose its guard. Expanding a set too
/// soon treats an undefined source as an empty set.
pub(crate) fn defer_set_lowering(expr: &Expression) -> bool {
    expr.with_resolved(|source| match source {
        Expression::SafeIndex(..) | Expression::UnsafeIndex(..) => {
            matches!(
                source.return_type(),
                ReturnType::Set(_) | ReturnType::MSet(_)
            )
        }
        Expression::Parts(_, p) | Expression::Participants(_, p) => p
            .with_resolved(|body| {
                matches!(
                    body,
                    Expression::UnsafeIndex(..) | Expression::SafeIndex(..)
                )
            })
            .unwrap_or(false),
        Expression::ImageSet(_, _, arg) | Expression::PreImage(_, _, arg) => {
            !arg.is_safe_resolving_lettings()
        }
        Expression::Bubble(..) => true,
        _ => false,
    })
    .unwrap_or(false)
}
