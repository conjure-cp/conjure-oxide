//! Rules for variables in domains.

use conjure_cp::domain_tightening::candidates::{IntegerBounds, integer_membership};

use conjure_cp::{
    ast::{
        DecisionVariable, DeclarationKind, Domain, Expression as Expr, HasDomain, Moo, Reference,
        SymbolTable,
    },
    rule_engine::{ApplicationError, ApplicationResult, RuleEffect, register_rule},
};

use ApplicationError::RuleNotApplicable;

/// Rewrites variables in domains.
///
/// Solvers require variable declarations to have ground domains. For integer domains that contain variables in them, we widen to a finite ground superset-domain and add constraints that enforce membership in the original (possibly variable-dependent) domain.
#[register_rule("Base", 8990, [Root], symbols_only)]
fn handle_variables_in_domains(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Root(_, _) = expr else {
        return Err(RuleNotApplicable);
    };

    // Fast path: models whose finds are already ground never need widening, and this rule is
    // attempted at the root after every rewrite, so keep the symbol-table scan behind a cheap
    // test.
    if !symbols_need_domain_widening(symbols) {
        return Err(RuleNotApplicable);
    }

    let mut bounds = IntegerBounds::default();
    let mut domain_guards = Vec::new();
    let mut declaration_updates = Vec::new();

    // Collect declarations first to avoid iterator invalidation while mutating declarations.
    let declarations: Vec<_> = symbols
        .clone()
        .into_iter_local()
        .map(|(_, decl)| decl)
        .collect();

    for decl in declarations {
        let Some(domain) = decl.as_find().map(|var| var.domain_of()) else {
            continue;
        };

        if domain.resolve().is_ok() {
            continue;
        }

        let Some(widened_domain) = bounds.candidates(&domain) else {
            return Err(RuleNotApplicable);
        };

        let Some(ranges) = domain.as_int() else {
            return Err(RuleNotApplicable);
        };
        let variable = Moo::new(Reference::new(decl.clone()).into());
        domain_guards.push(integer_membership(variable, ranges));
        let updated_kind = if decl.is_find_auxiliary() {
            DeclarationKind::FindAuxiliary(DecisionVariable::new(widened_domain))
        } else {
            DeclarationKind::Find(DecisionVariable::new(widened_domain))
        };
        declaration_updates.push((decl, updated_kind));
    }

    if declaration_updates.is_empty() {
        return Err(RuleNotApplicable);
    }

    Ok(
        RuleEffect::new(expr.clone(), domain_guards, SymbolTable::new())
            .with_declaration_updates(declaration_updates),
    )
}

/// Returns true iff some local declaration still has a non-ground domain.
///
/// Only unresolved domains can need widening / consistency guards. Ground integer finds must not
/// trigger the expensive symbol-table scan in [`handle_variables_in_domains`].
fn symbols_need_domain_widening(symbols: &SymbolTable) -> bool {
    symbols.iter_local().any(|(_, declaration)| {
        declaration.as_find().is_some_and(|variable| {
            let domain = &variable.domain;
            // `Domain::Unresolved` only means "not yet resolved", not "unresolvable": a domain
            // written against a `letting` is unresolved but resolves fine. Widening is needed only
            // when resolution actually fails, which is the condition the body acts on below.
            // Testing that here keeps the O(declarations) pass off every Root attempt in models
            // that merely name a domain letting.
            matches!(domain.as_ref(), Domain::Unresolved(_)) && domain.resolve().is_err()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{DeclarationPtr, Expression, IntVal, Metadata, Name, Range};
    use conjure_cp::rule_engine::{ApplicationError, get_rule_by_name};

    /// Builds a Root expression with no constraints (domain widening only looks at symbols).
    fn empty_root() -> Expression {
        Expression::Root(Metadata::new(), vec![])
    }

    #[test]
    fn symbols_need_domain_widening_false_for_ground_int_finds() {
        let mut symbols = SymbolTable::new();
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::int(vec![Range::Bounded(1, 3)]));
        symbols.insert(x).expect("insert x");
        assert!(!symbols_need_domain_widening(&symbols));
    }

    #[test]
    fn symbols_need_domain_widening_true_for_unresolved_int_find() {
        let mut symbols = SymbolTable::new();
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::int(vec![Range::Bounded(1, 3)]));
        symbols.insert(x.clone()).expect("insert x");
        let y_domain = Domain::int(vec![Range::Bounded(
            IntVal::Const(1),
            IntVal::Reference(Reference::new(x)),
        )]);
        let y = DeclarationPtr::new_find(Name::user("y"), y_domain);
        symbols.insert(y).expect("insert y");
        assert!(symbols_need_domain_widening(&symbols));
    }

    #[test]
    fn handle_variables_in_domains_skips_ground_only_models() {
        let mut symbols = SymbolTable::new();
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::int(vec![Range::Bounded(1, 3)]));
        symbols.insert(x).expect("insert x");
        let rule = get_rule_by_name("handle_variables_in_domains").expect("rule registered");
        let err = rule.apply(&empty_root(), &symbols).unwrap_err();
        assert!(matches!(err, ApplicationError::RuleNotApplicable));
    }

    #[test]
    fn handle_variables_in_domains_widens_unresolved_int_find() {
        let mut symbols = SymbolTable::new();
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::int(vec![Range::Bounded(1, 3)]));
        symbols.insert(x.clone()).expect("insert x");
        let y_domain = Domain::int(vec![Range::Bounded(
            IntVal::Const(1),
            IntVal::Reference(Reference::new(x)),
        )]);
        let y = DeclarationPtr::new_find(Name::user("y"), y_domain);
        symbols.insert(y.clone()).expect("insert y");

        let rule = get_rule_by_name("handle_variables_in_domains").expect("rule registered");
        let result = rule.apply(&empty_root(), &symbols).expect("should widen y");
        let updated: Vec<_> = result.updated_declaration_names().collect();
        assert!(
            updated.contains(&Name::user("y")),
            "expected declaration update for unresolved find y, got {updated:?}"
        );
        assert!(
            !result.new_top.is_empty(),
            "expected consistency guards for widened domain"
        );
    }
}
