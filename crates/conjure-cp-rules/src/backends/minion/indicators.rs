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

/// After expansion, several sums may test the same assignment. Give each
/// distinct `x = k` one Boolean before sum flattening allocates independent
/// integer auxiliaries for every `toInt`. Keep the sum and its multiplicities.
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
            let updated = replacement.get_or_insert_with(|| items.to_vec());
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
    let mut updated = constraints.to_vec();
    for (i, replacement) in rewritten {
        updated[i] = replacement;
    }
    Ok(RuleEffect::new(
        Expr::AbstractLiteral(meta.clone(), AbstractLiteral::Matrix(updated, axis.clone())),
        definitions,
        additions,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::DeclarationPtr;

    #[test]
    fn repeated_indicator_keeps_both_summands_and_has_one_definition() {
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::int(vec![Range::Bounded(1, 3)]));
        let test = Expr::Eq(
            Metadata::new(),
            Moo::new(Atom::new_ref(x).into()),
            Moo::new(1.into()),
        );
        let term = Expr::ToInt(Metadata::new(), Moo::new(test));
        let sum = Expr::Sum(Metadata::new(), Moo::new(matrix_expr![term.clone(), term]));
        let bound = Expr::Leq(Metadata::new(), Moo::new(sum), Moo::new(1.into()));
        let expr = matrix_expr![bound.clone(), bound];
        let rule = conjure_cp::rule_engine::get_rule_by_name("share_sum_indicators").unwrap();
        let result = rule.apply(&expr, &SymbolTable::new()).unwrap();
        assert_eq!(result.new_top.len(), 1);
        let Expr::MinionReify(_, _, var) = &result.new_top[0] else {
            panic!("expected a reified comparison")
        };
        for comparison in result.new_expression.unwrap_list_ref().unwrap() {
            let Expr::Leq(_, lhs, _) = comparison else {
                panic!("expected comparison")
            };
            let Expr::Sum(_, terms) = lhs.as_ref() else {
                panic!("expected sum")
            };
            let items = terms.unwrap_list_ref().unwrap();
            assert_eq!(items.len(), 2);
            assert!(items.iter().all(|item| matches!(item, Expr::ToInt(_, input) if matches!(input.as_ref(), Expr::Atomic(_, atom) if atom == var))));
        }
    }
}
