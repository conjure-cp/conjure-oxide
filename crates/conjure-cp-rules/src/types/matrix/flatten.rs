use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, ReturnType, SymbolTable,
    Typeable, eval_constant, matrix,
};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// `flatten([[a, b], [c, d]])` ~~> `[a, b, c, d]`.
///
/// `flatten(1, [[[a], [b]]]) ~~> [[a], [b]]`.
///
/// Handles a flatten whose argument is written out as a matrix literal. Constant-folded
/// literal rows are included: their literal elements are materialised as expressions.
/// [`flatten_matrix_components`](super::components) covers a reference carrying the
/// `MatrixComponents` representation; without this rule a `sum(flatten(...))` over literal rows
/// survives to the solver adaptor, which has no atomic expression to load.
#[register_rule("Base", 8000, [Flatten])]
fn flatten_matrix_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Flatten(_, depth, matrix) = expr else {
        return Err(RuleNotApplicable);
    };

    if depth
        .as_ref()
        .is_some_and(|n| eval_constant(n) == Some(Literal::Int(0)))
    {
        return Ok(RuleEffect::pure((**matrix).clone()));
    }
    let matrix = without_annotations(matrix);
    // A single axis also needs one-based positions, even for a sparse input.
    if !matrix.is_matrix_literal() {
        return Err(RuleNotApplicable);
    }

    let mut flat_values = Vec::new();
    collect_matrix_literal_leaves(matrix, &mut flat_values).ok_or(RuleNotApplicable)?;
    rebuild_flattened(expr, flat_values)
}

/// Give literal cells and represented cells the same row-major shape.
pub(super) fn rebuild_flattened(expr: &Expr, leaves: Vec<Expr>) -> ApplicationResult {
    if matches!(expr, Expr::Flatten(_, None, _)) {
        return Ok(RuleEffect::pure(into_matrix_expr![leaves]));
    }
    let domain = expr.domain_of().ok_or(RuleNotApplicable)?;
    let (_, axes) = domain.as_matrix().ok_or(RuleNotApplicable)?;
    let ground = domain.resolve().map_err(|_| RuleNotApplicable)?;
    let shape = matrix::shape_of_dom(&ground).map_err(|_| RuleNotApplicable)?;
    if shape.size != leaves.len() {
        return Err(RuleNotApplicable);
    }
    let result = matrix::unflatten_matrix(&leaves, &axes, &shape.strides);
    // Empty rows cannot witness the labels on subsequent axes.
    // A later slice still has to check those coordinates.
    if leaves.is_empty() && axes.len() > 1 {
        return Ok(RuleEffect::pure(Expr::DomainAnnotation(
            Metadata::new(),
            Moo::new(result),
            domain,
        )));
    }
    Ok(RuleEffect::pure(result))
}

/// Expose the literal inside a type or representation annotation.
fn without_annotations(mut expr: &Expr) -> &Expr {
    while let Expr::TypeAnnotation(_, inner, _) | Expr::DomainAnnotation(_, inner, _) = expr {
        expr = inner;
    }
    expr
}

/// Appends literal matrix leaves in row-major order. A matrix reference has no literal leaves.
fn collect_matrix_literal_leaves(expr: &Expr, leaves: &mut Vec<Expr>) -> Option<()> {
    match without_annotations(expr) {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(elements, _)) => {
            for element in elements {
                collect_matrix_literal_leaves(element, leaves)?;
            }
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(row @ AbstractLiteral::Matrix(..))),
        ) => {
            leaves.extend(matrix::flatten(row).cloned().map(Expr::from));
        }
        _ if matches!(expr.return_type(), ReturnType::Matrix(_)) => return None,
        _ => leaves.push(expr.clone()),
    }
    Some(())
}
