//! Rules for variables in domains.

use conjure_cp::collections::{HashMap, HashMapExt};

use conjure_cp::{
    ast::{
        Atom, DecisionVariable, DeclarationKind, Domain, DomainPtr, Expression as Expr, HasDomain,
        IntVal, Literal as Lit, Metadata, Moo, Name, Range, Reference, SymbolTable,
    },
    bug,
    rule_engine::{ApplicationError, ApplicationResult, RuleEffect, register_rule},
};

use ApplicationError::RuleNotApplicable;

type IntBoundsCache = HashMap<Name, (i32, i32)>;
type VisitingStack = Vec<Name>;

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

    let mut known_int_bounds: IntBoundsCache = HashMap::new();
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

        if let Some(bounds) =
            int_domain_bounds_from_domain(&domain, symbols, &mut known_int_bounds, &mut Vec::new())
        {
            known_int_bounds.insert(decl.name().clone(), bounds);
        }

        if domain.resolve().is_ok() {
            continue;
        }

        let Some(widened_domain) =
            resolve_or_widen_int_domain(&domain, symbols, &mut known_int_bounds, &mut Vec::new())
        else {
            return Err(RuleNotApplicable);
        };

        let Some(guards) = domain_consistency_constraints(&decl, &domain) else {
            return Err(RuleNotApplicable);
        };

        domain_guards.extend(guards);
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
        declaration.domain().is_some_and(|domain| {
            // `Domain::Unresolved` only means "not yet resolved", not "unresolvable": a domain
            // written against a `letting` is unresolved but resolves fine. Widening is needed only
            // when resolution actually fails, which is the condition the body acts on below.
            // Testing that here keeps the O(declarations) pass off every Root attempt in models
            // that merely name a domain letting.
            matches!(domain.as_ref(), Domain::Unresolved(_)) && domain.resolve().is_err()
        })
    })
}

/// Resolves an integer domain when possible; otherwise computes a finite widened domain
/// by replacing symbolic bounds with conservative numeric bounds.
fn resolve_or_widen_int_domain(
    domain: &DomainPtr,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<DomainPtr> {
    if let Ok(resolved) = domain.resolve() {
        return Some(resolved.into());
    }

    let ranges = domain.as_ref().as_int()?;
    let widened_ranges: Vec<Range<i32>> = ranges
        .iter()
        .map(|range| int_range_bounds(range, symbols, known_int_bounds, visiting))
        .map(|bounds| bounds.map(|(lo, hi)| Range::new(Some(lo), Some(hi))))
        .collect::<Option<Vec<_>>>()?;

    Some(Domain::int_ground(widened_ranges))
}

/// Returns overall numeric bounds for an unresolved integer domain.
fn int_domain_bounds_from_domain(
    domain: &DomainPtr,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<(i32, i32)> {
    let ranges = domain.as_ref().as_int()?;
    let mut lower = i32::MAX;
    let mut upper = i32::MIN;

    for range in ranges {
        let (lo, hi) = int_range_bounds(&range, symbols, known_int_bounds, visiting)?;
        lower = lower.min(lo);
        upper = upper.max(hi);
    }

    Some((lower, upper))
}

/// Computes numeric bounds for a possibly symbolic integer range.
fn int_range_bounds(
    range: &Range<IntVal>,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<(i32, i32)> {
    match range {
        Range::Single(v) => int_val_bounds(v, symbols, known_int_bounds, visiting),
        Range::Bounded(l, r) => {
            let (ll, lh) = int_val_bounds(l, symbols, known_int_bounds, visiting)?;
            let (rl, rh) = int_val_bounds(r, symbols, known_int_bounds, visiting)?;
            Some((ll.min(lh), rl.max(rh)))
        }
        Range::Unbounded | Range::UnboundedL(_) | Range::UnboundedR(_) => None,
    }
}

/// Computes numeric bounds for an unresolved integer value.
fn int_val_bounds(
    value: &IntVal,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<(i32, i32)> {
    if let Ok(v) = value.resolve() {
        return Some((v, v));
    }

    match value {
        IntVal::Const(v) => Some((*v as i32, *v as i32)),
        IntVal::Reference(reference) => {
            let name = reference.name().clone();
            int_bounds_for_name(&name, symbols, known_int_bounds, visiting)
        }
        IntVal::Expr(expr) => {
            let domain = expression_int_bounds(expr, symbols, known_int_bounds, visiting)?;
            int_domain_bounds_from_domain(&domain, symbols, known_int_bounds, visiting)
        }
    }
}

/// Resolves cached or derived bounds for a declaration by name.
fn int_bounds_for_name(
    name: &Name,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<(i32, i32)> {
    if let Some(bounds) = known_int_bounds.get(name).copied() {
        return Some(bounds);
    }

    if visiting.contains(name) {
        return None;
    }

    visiting.push(name.clone());
    let maybe_bounds = symbols
        .lookup(name)
        .and_then(|decl| decl.domain())
        .and_then(|domain| {
            int_domain_bounds_from_domain(&domain, symbols, known_int_bounds, visiting)
        });
    visiting.pop();
    let bounds = maybe_bounds?;
    known_int_bounds.insert(name.clone(), bounds);
    Some(bounds)
}

/// Computes a conservative ground integer domain for an expression.
fn expression_int_bounds(
    expr: &Moo<Expr>,
    symbols: &SymbolTable,
    known_int_bounds: &mut IntBoundsCache,
    visiting: &mut VisitingStack,
) -> Option<DomainPtr> {
    if let Some(Lit::Int(v)) = conjure_cp::ast::eval_constant(expr) {
        return Some(Domain::int_ground(vec![Range::Single(v)]));
    }

    let domain = expr.as_ref().domain_of()?;
    resolve_or_widen_int_domain(&domain, symbols, known_int_bounds, visiting)
}

/// Builds guards ensuring widened integer find domains still satisfy original symbolic bounds.
fn domain_consistency_constraints(
    declaration: &conjure_cp::ast::DeclarationPtr,
    original_domain: &DomainPtr,
) -> Option<Vec<Expr>> {
    if original_domain.resolve().is_ok() {
        return Some(Vec::new());
    }

    let ranges = original_domain.as_ref().as_int()?;
    if ranges.is_empty() {
        return None;
    }

    let var_expr = Expr::Atomic(
        Metadata::new(),
        Atom::Reference(Reference::new(declaration.clone())),
    );
    let mut allowed_intervals = Vec::new();

    let make_expr =
        |iv: IntVal| Expr::try_from(iv).unwrap_or_else(|e| bug!("invalid int domain range: {e}"));

    for range in ranges {
        let interval = match range {
            Range::Single(v) => Expr::Eq(
                Metadata::new(),
                Moo::new(var_expr.clone()),
                Moo::new(make_expr(v)),
            ),
            Range::Bounded(l, r) => {
                let geq = Expr::Geq(
                    Metadata::new(),
                    Moo::new(var_expr.clone()),
                    Moo::new(make_expr(l)),
                );
                let leq = Expr::Leq(
                    Metadata::new(),
                    Moo::new(var_expr.clone()),
                    Moo::new(make_expr(r)),
                );
                Expr::And(
                    Metadata::new(),
                    Moo::new(conjure_cp::into_matrix_expr!(vec![geq, leq])),
                )
            }
            Range::Unbounded | Range::UnboundedL(_) | Range::UnboundedR(_) => return None,
        };
        allowed_intervals.push(interval);
    }

    let guard = if allowed_intervals.len() == 1 {
        allowed_intervals.remove(0)
    } else {
        Expr::Or(
            Metadata::new(),
            Moo::new(conjure_cp::into_matrix_expr!(allowed_intervals)),
        )
    };

    Some(vec![guard])
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{DeclarationPtr, Expression};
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
