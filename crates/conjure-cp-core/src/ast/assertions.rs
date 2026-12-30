//! Debug-only structural assertions for AST/model integrity.
//!
//! The assertions in this module validate a few key invariants:
//! - `Root` exists exactly once, at the top-level model root, and nowhere else.
//! - all referenced names resolve to declarations present in reachable symbol tables.
//! - a combined model well-formedness check that applies all assertions.

use super::Model;

#[cfg(debug_assertions)]
use crate::collections::{HashSet, HashSetExt};
#[cfg(debug_assertions)]
use std::collections::BTreeSet;

#[cfg(debug_assertions)]
use super::{Expression, Name, Reference, SymbolTablePtr, serde::HasId};
#[cfg(debug_assertions)]
use uniplate::Biplate;

/// Debug-assert that a model is well-formed by applying all AST assertions in this module.
#[cfg(debug_assertions)]
pub fn debug_assert_model_well_formed(model: &Model, origin: &str) {
    debug_assert_root_at_top_level_only(model, origin);
    debug_assert_all_names_resolved(model, origin);
}

/// Debug-assert that a model is well-formed by applying all AST assertions in this module.
#[cfg(not(debug_assertions))]
pub fn debug_assert_model_well_formed(_model: &Model, _origin: &str) {}

/// Debug-assert that all names referenced by expressions/domains resolve to declared symbols.
#[cfg(debug_assertions)]
pub fn debug_assert_all_names_resolved(model: &Model, origin: &str) {
    let mut declared_names: BTreeSet<Name> = BTreeSet::new();
    let mut referenced_names: BTreeSet<Name> = BTreeSet::new();

    // A temporary generator can see a snapshot of the outer names. The
    // declarations themselves are shared: an outer letting may already refer
    // to an auxiliary created after the snapshot. Check its body in its owner.
    let mut seen = HashSet::new();
    for table_ptr in model_symbol_tables(model) {
        if !seen.insert(table_ptr.id()) {
            continue;
        }
        let table = table_ptr.read();

        for (name, decl) in table.iter_local() {
            declared_names.insert(name.clone());

            if let Some(expr) = decl.as_value_letting() {
                referenced_names.extend(
                    Biplate::<Reference>::universe_bi(&*expr)
                        .into_iter()
                        .filter_map(referenced_name),
                );
            }

            // This is a structural check. Inferring a value's domain
            // here can instantiate a call just to check a parsed model.
            let stored_domain = match &*decl.kind() {
                super::DeclarationKind::ValueLetting(_, domain) => domain.clone(),
                super::DeclarationKind::QuantifiedExpr(_)
                | super::DeclarationKind::TemporaryValueLetting(_) => None,
                _ => decl.domain(),
            };
            if let Some(domain) = stored_domain {
                referenced_names.extend(
                    Biplate::<Reference>::universe_bi(domain.as_ref())
                        .into_iter()
                        .filter_map(referenced_name),
                );
            }
        }
    }

    referenced_names.extend(
        Biplate::<Reference>::universe_bi(model.root())
            .into_iter()
            .filter_map(referenced_name),
    );

    if let Some(dominance) = &model.dominance {
        referenced_names.extend(
            Biplate::<Reference>::universe_bi(dominance)
                .into_iter()
                .filter_map(referenced_name),
        );
    }

    if let Some(objective) = &model.objective {
        referenced_names.extend(
            Biplate::<Reference>::universe_bi(&objective.expression)
                .into_iter()
                .filter_map(referenced_name),
        );
    }

    for clause in model.sat_decisions() {
        for literal in clause.expressions().into_iter() {
            referenced_names.extend(
                Biplate::<Reference>::universe_bi(literal)
                    .into_iter()
                    .filter_map(referenced_name),
            );
        }
    }

    // Enclosing declarations are still visible to references in this model.
    let mut parent = model.symbols().parent().clone();
    while let Some(ptr) = parent.take() {
        if !seen.insert(ptr.id()) {
            break;
        }
        let scope = ptr.read();
        declared_names.extend(scope.iter_local().map(|(name, _)| name.clone()));
        parent.clone_from(scope.parent());
    }

    let unresolved: Vec<Name> = referenced_names
        .difference(&declared_names)
        .cloned()
        .collect();

    debug_assert!(
        unresolved.is_empty(),
        "Model from '{origin}' contains unresolved names: {unresolved:?}"
    );
}

/// Debug-assert that all names referenced by expressions/domains resolve to declared symbols.
#[cfg(not(debug_assertions))]
pub fn debug_assert_all_names_resolved(_model: &Model, _origin: &str) {}

#[cfg(debug_assertions)]
fn referenced_name(reference: Reference) -> Option<Name> {
    // An opened query can refer to another checked body owned by the
    // original module. That private callee is resolved by identity and
    // is not a variable of the temporary solver model.
    if matches!(
        &*reference.ptr().kind(),
        super::DeclarationKind::ModuleBody(_) | super::DeclarationKind::ParameterisedLetting(_)
    ) {
        return None;
    }
    Some(canonical_resolution_name(&reference.name()).clone())
}

#[cfg(debug_assertions)]
fn canonical_resolution_name(name: &Name) -> &Name {
    match name {
        // Names wrapped in a selected representation still resolve through the source declaration.
        Name::WithRepresentation(inner, _) => canonical_resolution_name(inner),
        _ => name,
    }
}

/// Debug-assert that there is exactly one `Root` expression, and it is the model's top-level root.
#[cfg(debug_assertions)]
pub fn debug_assert_root_at_top_level_only(model: &Model, origin: &str) {
    debug_assert!(
        matches!(model.root(), Expression::Root(_, _)),
        "Model from '{origin}' does not have Root at top-level"
    );

    let root_count_in_main_tree = Biplate::<Expression>::universe_bi(model)
        .iter()
        .filter(|expr| matches!(expr, Expression::Root(_, _)))
        .count();

    let root_count_in_clauses = model
        .sat_decisions()
        .iter()
        .flat_map(|clause| clause.expressions().into_iter())
        .map(|expr| {
            Biplate::<Expression>::universe_bi(expr)
                .iter()
                .filter(|inner| matches!(inner, Expression::Root(_, _)))
                .count()
        })
        .sum::<usize>();

    let total_root_count = root_count_in_main_tree + root_count_in_clauses;
    debug_assert_eq!(
        total_root_count, 1,
        "Model from '{origin}' should contain exactly one Root expression at top-level, found {total_root_count}"
    );
}

/// Debug-assert that there is exactly one `Root` expression, and it is the model's top-level root.
#[cfg(not(debug_assertions))]
pub fn debug_assert_root_at_top_level_only(_model: &Model, _origin: &str) {}

/// Scopes owned by this model, excluding snapshots of its enclosing scopes.
#[cfg(debug_assertions)]
fn model_symbol_tables(model: &Model) -> Vec<SymbolTablePtr> {
    let mut pending_tables: Vec<SymbolTablePtr> = vec![model.symbols_ptr_unchecked().clone()];
    for (_, decl) in model.symbols().iter_local() {
        pending_tables.extend(super::module::owned_tables(decl));
        if let Some(value) = decl.as_value_letting() {
            pending_tables.extend(Biplate::<SymbolTablePtr>::universe_bi(&*value));
        }
    }
    pending_tables.extend(Biplate::<SymbolTablePtr>::universe_bi(model.root()));

    if let Some(dominance) = &model.dominance {
        pending_tables.extend(Biplate::<SymbolTablePtr>::universe_bi(dominance));
    }

    if let Some(objective) = &model.objective {
        pending_tables.extend(Biplate::<SymbolTablePtr>::universe_bi(
            &objective.expression,
        ));
    }

    for clause in model.sat_decisions() {
        for literal in clause.expressions().into_iter() {
            pending_tables.extend(Biplate::<SymbolTablePtr>::universe_bi(literal));
        }
    }

    pending_tables
}
