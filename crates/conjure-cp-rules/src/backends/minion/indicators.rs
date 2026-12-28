//! Share Boolean indicators across a family of sums.
use super::*;

/// Recognise a total test on an integer decision variable. Declaration identity
/// distinguishes variables with the same spelling in different scopes.
fn indicator(term: &Expr) -> Option<(&Reference, i32)> {
    let Expr::ToInt(_, test) = term else {
        return None;
    };
    let Expr::Eq(_, lhs, rhs) = test.as_ref() else {
        return None;
    };
    let (x, k) = match (lhs.as_ref(), rhs.as_ref()) {
        (Expr::Atomic(_, Atom::Reference(x)), Expr::Atomic(_, Atom::Literal(Lit::Int(k))))
        | (Expr::Atomic(_, Atom::Literal(Lit::Int(k))), Expr::Atomic(_, Atom::Reference(x))) => {
            (x, k)
        }
        _ => return None,
    };
    if x.ptr().as_find().is_none()
        || !matches!(x.resolved_domain()?.as_ref(), GroundDomain::Int(..))
    {
        return None;
    }
    Some((x, *k))
}

/// `sum([toInt(x = k), ...]) <= n ~~> sum([toInt(b), ...]) <= n` with `b <-> (x = k)`.
/// In an expanded list of sum comparisons, share one Boolean per integer
/// decision variable and constant. Keep every occurrence in the sum.
#[register_rule("Minion", 4700, [AbstractLiteral / Leq, AbstractLiteral / Geq, AbstractLiteral / Eq])]
fn share_sum_indicators(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::AbstractLiteral(meta, AbstractLiteral::Matrix(constraints, axis)) = expr else {
        return Err(RuleNotApplicable);
    };
    let mut additions = symbols.auxiliary_bindings();
    let mut tests = HashMap::new();
    let mut definitions = Vec::new();
    let mut rewritten = Vec::new();
    for (pos, constraint) in constraints.iter().enumerate() {
        let (Expr::Leq(_, lhs, _) | Expr::Geq(_, lhs, _) | Expr::Eq(_, lhs, _)) = constraint else {
            continue;
        };
        let Expr::Sum(_, args) = lhs.as_ref() else {
            continue;
        };
        let Expr::AbstractLiteral(_, AbstractLiteral::Matrix(items, indices)) = args.as_ref()
        else {
            continue;
        };
        let mut replacement = None;
        for (n, item) in items.iter().enumerate() {
            let Some((x, k)) = indicator(item) else {
                continue;
            };
            let var = tests.entry((x.id(), k)).or_insert_with(|| {
                let var = Atom::new_ref(additions.gen_find_auxiliary(&Domain::bool()));
                let test = Expr::FlatWatchedLiteral(Metadata::new(), x.clone(), Lit::Int(k));
                definitions.push(Expr::MinionReify(
                    Metadata::new(),
                    Moo::new(test),
                    var.clone(),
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
