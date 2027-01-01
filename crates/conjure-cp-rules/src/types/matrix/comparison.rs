use conjure_cp::ast::{AbstractLiteral, Atom, Expression as Expr, Metadata, Moo, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError::{DomainError, RuleNotApplicable},
    ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{ast::matrix, essence_expr};

/// The bounds guard of a lookup has already been checked.
/// `m[i] = m[i] ~~> true` for a total cell. Comparing its components
/// can require building a matrix of unrepresented compound values.
/// Matrices with the same index labels compare element by element.
#[register_rule("Base", 3000, [Eq, Neq])]
fn flatten_matrix_eq_neq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (a, b) = match expr {
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b) => (a, b),
        _ => return Err(RuleNotApplicable),
    };

    if matches!(a.as_ref(), Expr::SafeIndex(..)) && a == b && a.is_safe_resolving_lettings() {
        return Ok(RuleEffect::pure(matches!(expr, Expr::Eq(..)).into()));
    }

    let a_idx_domains = matrix::bound_index_domains_of_expr(a.as_ref()).ok_or(RuleNotApplicable)?;
    let b_idx_domains = matrix::bound_index_domains_of_expr(b.as_ref()).ok_or(RuleNotApplicable)?;

    if !matrix::same_index_domains(&a_idx_domains, &b_idx_domains) {
        return Ok(RuleEffect::pure(matches!(expr, Expr::Neq(..)).into()));
    }

    let pairs = matrix::try_enumerate_indices(a_idx_domains)
        .map_err(|_| DomainError)?
        .map(|idx_lits| {
            let idx_vec: Vec<_> = idx_lits
                .into_iter()
                .map(|lit| Atom::Literal(lit).into())
                .collect();
            (
                Expr::UnsafeIndex(Metadata::new(), a.clone(), idx_vec.clone()),
                Expr::UnsafeIndex(Metadata::new(), b.clone(), idx_vec),
            )
        });

    let new_expr = match expr {
        Expr::Eq(..) => {
            let eqs: Vec<_> = pairs.map(|(a, b)| essence_expr!(&a = &b)).collect();
            Expr::And(
                Metadata::new(),
                Moo::new(Expr::AbstractLiteral(
                    Metadata::new(),
                    AbstractLiteral::matrix_implied_indices(eqs),
                )),
            )
        }
        Expr::Neq(..) => {
            let neqs: Vec<_> = pairs.map(|(a, b)| essence_expr!(&a != &b)).collect();
            Expr::Or(
                Metadata::new(),
                Moo::new(Expr::AbstractLiteral(
                    Metadata::new(),
                    AbstractLiteral::matrix_implied_indices(neqs),
                )),
            )
        }
        _ => conjure_cp::bug!("expected matrix equality or inequality"),
    };

    Ok(RuleEffect::pure(new_expr))
}
