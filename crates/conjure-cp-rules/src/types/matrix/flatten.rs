use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, ReturnType, SymbolTable, Typeable, matrix,
};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// `flatten([[a, b], [c, d]])` ~~> `[a, b, c, d]`.
///
/// Handles a flatten whose argument is written out as a matrix literal. Constant-folded
/// literal rows are included: their literal elements are materialised as expressions.
/// [`flatten_matrix_components`](super::components) covers a reference carrying the
/// `MatrixComponents` representation; without this rule a `sum(flatten(...))` over literal rows
/// survives to the solver adaptor, which has no atomic expression to load.
#[register_rule("Base", 8000, [Flatten])]
fn flatten_matrix_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Flatten(_, None, matrix) = expr else {
        // TODO handle flatten with n dimension option
        return Err(RuleNotApplicable);
    };

    let matrix = without_annotations(matrix);
    // An empty outer axis has no row from which to recover the remaining rank.
    let nested_or_empty = match matrix {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(rows, _)) => {
            rows.is_empty()
                || rows
                    .iter()
                    .any(|row| without_annotations(row).is_matrix_literal())
        }
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Matrix(rows, _))),
        ) => {
            rows.is_empty()
                || rows
                    .iter()
                    .any(|row| matches!(row, Literal::AbstractLiteral(AbstractLiteral::Matrix(..))))
        }
        _ => false,
    };
    if !nested_or_empty {
        return Err(RuleNotApplicable);
    }

    let mut flat_values = Vec::new();
    collect_matrix_literal_leaves(matrix, &mut flat_values).ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(into_matrix_expr![flat_values]))
}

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
