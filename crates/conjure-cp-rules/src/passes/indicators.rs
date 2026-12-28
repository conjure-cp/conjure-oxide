//! Share Boolean indicators across a family of sums.
use conjure_cp::ast::{
    AbstractLiteral, Atom, Domain, Expression as Expr, GroundDomain, Literal as Lit, Metadata, Moo,
    Reference, SymbolTable,
};
use conjure_cp::collections::{HashMap, HashMapExt, HashSet, HashSetExt};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use uniplate::Uniplate;

/// Recognise a total test on an integer decision variable. Declaration identity
/// distinguishes variables with the same spelling in different scopes.
fn indicator(test: &Expr) -> Option<(&Reference, Vec<i32>, i32)> {
    let Expr::Eq(_, lhs, rhs) = test else {
        return None;
    };
    let (value, k) = match (lhs.as_ref(), rhs.as_ref()) {
        (value, Expr::Atomic(_, Atom::Literal(Lit::Int(k))))
        | (Expr::Atomic(_, Atom::Literal(Lit::Int(k))), value) => (value, *k),
        _ => return None,
    };
    let (subject, indices) = match value {
        Expr::SafeIndex(_, subject, indices) | Expr::UnsafeIndex(_, subject, indices) => {
            (subject.as_ref(), indices.as_slice())
        }
        _ => (value, &[][..]),
    };
    let Expr::Atomic(_, Atom::Reference(x)) = subject else {
        return None;
    };
    drop(x.ptr().as_find()?);
    let domain = x.resolved_domain()?;
    match domain.as_ref() {
        GroundDomain::Int(..) if indices.is_empty() => Some((x, Vec::new(), k)),
        GroundDomain::Matrix(inner, axes, _)
            if indices.len() == axes.len() && matches!(inner.as_ref(), GroundDomain::Int(..)) =>
        {
            // Arrays can remain whole on some backends. Only lift a cell
            // equality if its complete index is constant and in bounds.
            let labels = indices
                .iter()
                .zip(axes)
                .map(|(idx, axis)| {
                    let Expr::Atomic(_, Atom::Literal(v @ Lit::Int(i))) = idx else {
                        return None;
                    };
                    (axis.contains(v) == Ok(true)).then_some(*i)
                })
                .collect::<Option<Vec<_>>>()?;
            Some((x, labels, k))
        }
        _ => None,
    }
}

fn sum_terms(constraint: &Expr) -> Option<&AbstractLiteral<Expr>> {
    let (Expr::Leq(_, lhs, _) | Expr::Geq(_, lhs, _) | Expr::Eq(_, lhs, _)) = constraint else {
        return None;
    };
    let Expr::Sum(_, args) = lhs.as_ref() else {
        return None;
    };
    let Expr::AbstractLiteral(_, terms) = args.as_ref() else {
        return None;
    };
    Some(terms)
}

/// `sum([toInt(x = k), ...]) <= n ~~> sum([toInt(b), ...]) <= n` with `b <-> (x = k)`.
/// In an expanded list of sum comparisons, share one Boolean per integer
/// decision variable and constant. Keep every occurrence in the sum.
#[register_rule("Base", 19100, [AbstractLiteral / Leq, AbstractLiteral / Geq, AbstractLiteral / Eq])]
fn share_sum_indicators(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::AbstractLiteral(_, AbstractLiteral::Matrix(constraints, _)) = expr else {
        return Err(RuleNotApplicable);
    };
    // Counts such as the decomposition of allDifferent may contain no
    // repeated tests at all. Leave those to the backend.
    let mut seen = HashSet::new();
    let repeats = constraints.iter().filter_map(sum_terms).any(|terms| {
        let AbstractLiteral::Matrix(items, _) = terms else {
            return false;
        };
        items.iter().any(|item| {
            let Expr::ToInt(_, test) = item else {
                return false;
            };
            indicator(test).is_some_and(|(x, labels, k)| !seen.insert((x.id(), labels, k)))
        })
    });
    if !repeats {
        return Err(RuleNotApplicable);
    }
    flatten_sum_indicators(expr, symbols)
}

/// `toInt(x = k) ~~> toInt(b)` with `b <-> (x = k)` in a list of sum comparisons.
/// Minion needs a flat input for each term even if the tests are all
/// different. Introduce them in one pass instead of one rewrite per term.
#[register_rule("Minion", 19101, [AbstractLiteral / Leq, AbstractLiteral / Geq, AbstractLiteral / Eq])]
fn flatten_sum_indicators(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::AbstractLiteral(meta, AbstractLiteral::Matrix(constraints, axis)) = expr else {
        return Err(RuleNotApplicable);
    };
    let mut additions = symbols.auxiliary_bindings();
    let mut tests = HashMap::new();
    let mut definitions = Vec::new();
    let mut rewritten = Vec::new();
    for (pos, constraint) in constraints.iter().enumerate() {
        let Some(AbstractLiteral::Matrix(items, indices)) = sum_terms(constraint) else {
            continue;
        };
        let mut replacement = None;
        for (n, item) in items.iter().enumerate() {
            let Expr::ToInt(_, test) = item else { continue };
            let Some((x, labels, k)) = indicator(test) else {
                continue;
            };
            let var = tests.entry((x.id(), labels, k)).or_insert_with(|| {
                let var = Atom::new_ref(additions.gen_find_auxiliary(&Domain::bool()));
                definitions.push(Expr::Iff(
                    Metadata::new(),
                    Moo::new(var.clone().into()),
                    test.clone(),
                ));
                var
            });
            let updated = replacement.get_or_insert_with(|| items.clone());
            updated[n] = Expr::ToInt(Metadata::new(), Moo::new(var.clone().into()));
        }
        if let Some(updated) = replacement {
            let sum = Expr::Sum(
                Metadata::new(),
                Moo::new(into_matrix_expr![updated; indices.clone()]),
            );
            let mut children = constraint.children();
            children[0] = sum;
            rewritten.push((pos, constraint.with_children(children)));
        }
    }
    if rewritten.is_empty() {
        return Err(RuleNotApplicable);
    }
    let mut updated = constraints.clone();
    for (i, replacement) in rewritten {
        updated[i] = replacement;
    }
    Ok(RuleEffect::new(
        Expr::AbstractLiteral(meta.clone(), AbstractLiteral::Matrix(updated, axis.clone())),
        definitions,
        additions,
    ))
}
