mod components;
mod horizontal;
mod packed;

pub use components::VariantComponents;
pub use packed::VariantPacked;

use conjure_cp::ast::{AbstractLiteral, Atom, Expression as Expr, Literal, Name};

/// A variant can still have a symbolic payload, or already be a constant.
fn variant_literal(expr: &Expr) -> Option<(Name, Expr)> {
    match expr {
        Expr::AbstractLiteral(_, AbstractLiteral::Variant(field)) => {
            Some((field.name.clone(), field.value.clone()))
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Variant(field))),
        ) => Some((field.name.clone(), Expr::from(field.value.clone()))),
        _ => None,
    }
}

/// Can the comparison hold when the alternative is inactive? An inactive
/// Boolean field is false, so only `v[b] = true` and `v[b] != false` can
/// use the direct tag check. Compare other Boolean results after projection.
fn needs_boolean_projection(
    field: &conjure_cp::ast::Expression,
    other: &conjure_cp::ast::Expression,
    neq: bool,
) -> bool {
    use conjure_cp::ast::{Expression, ReturnType};
    field.try_return_type() == Some(ReturnType::Bool)
        && !matches!(other, Expression::Atomic(_, Atom::Literal(Literal::Bool(value))) if *value != neq)
}
