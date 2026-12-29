//! Copy comprehension scopes while keeping references to enclosing declarations.
use crate::{
    ast::{
        DeclarationKind, DeclarationPtr, Domain, DomainPtr, Expression, Expression as Expr, IntVal,
        Moo, Name, Range, Reference, SymbolTablePtr, UnresolvedDomain,
        comprehension::{Comprehension, ComprehensionQualifier},
        serde::{HasId as _, ObjId},
    },
    collections::{HashMap, HashMapExt},
};
use std::collections::hash_map::Entry;
use uniplate::Biplate;

/// Copies nested comprehension scopes before instantiating an enclosing assignment.
///
/// DeclarationPtr traversal reconstructs declarations in place. Without fresh local
/// declarations, concretising a nested collection generator changes the template used
/// for every subsequent outer assignment. Preserve aliases within this copy, while
/// retaining references to decisions and other declarations outside these scopes.
pub fn detach_comprehension_scopes(expr: Expression) -> Expression {
    if !expr.any_expression(|expression| matches!(expression, Expression::Comprehension(_, _))) {
        return expr;
    }

    let mut tables: HashMap<ObjId, SymbolTablePtr> = HashMap::new();
    let mut declarations = HashMap::new();
    let mut original_declarations = Vec::new();
    // Allocate every local copy before rebinding references between nested scopes.
    let mut pending = Biplate::<Comprehension>::children_bi(&expr);
    while let Some(comprehension) = pending.pop_front() {
        pending.extend(Biplate::<Comprehension>::children_bi(
            &comprehension.return_expression,
        ));
        for qualifier in &comprehension.qualifiers {
            if let ComprehensionQualifier::Condition(condition) = qualifier {
                pending.extend(Biplate::<Comprehension>::children_bi(condition));
            }
        }
        let Entry::Vacant(entry) = tables.entry(comprehension.symbols.id()) else {
            continue;
        };
        entry.insert(comprehension.symbols.detach());
        for (_, original) in comprehension.symbols().iter_local() {
            if let Entry::Vacant(entry) = declarations.entry(original.id()) {
                entry.insert(original.clone().detach());
                if let DeclarationKind::QuantifiedExpr(source)
                | DeclarationKind::ValueLetting(source, _) = &*original.kind()
                {
                    pending.extend(Biplate::<Comprehension>::children_bi(source));
                }
                original_declarations.push(original.clone());
            }
        }
    }
    let rebind = |declaration: DeclarationPtr| {
        declarations
            .get(&declaration.id())
            .cloned()
            .unwrap_or(declaration)
    };
    for original in original_declarations {
        let kind = match original.kind().clone() {
            DeclarationKind::Quantified(q) => {
                let domain = if q.domain().as_ground().is_some() {
                    q.domain().clone()
                } else if let Ok(bound) = q.domain().resolve() {
                    // A filtered matrix can outlive its enclosing generator.
                    // Capture bounds such as int(1..i) while i and any local
                    // lettings that depend on it still have their values.
                    bound.into()
                } else {
                    replace_declaration_ptrs_in_domain(
                        q.domain().clone(),
                        &declarations,
                        &HashMap::new(),
                    )
                };
                DeclarationKind::Quantified(crate::ast::declaration::Quantified::new(
                    domain,
                    q.generator().cloned().map(rebind),
                ))
            }
            DeclarationKind::ValueLetting(value, domain) => DeclarationKind::ValueLetting(
                rebind_comprehension_references(value, &tables, &declarations),
                domain,
            ),
            DeclarationKind::QuantifiedExpr(source) => DeclarationKind::QuantifiedExpr(
                rebind_comprehension_references(source, &tables, &declarations),
            ),
            kind => kind.descend_bi(&rebind),
        };
        let mut detached = declarations[&original.id()].clone();
        let _ = detached.replace_kind(kind);
    }
    for table in tables.values() {
        let mut table = table.write();
        for (_, declaration) in table.iter_local_mut() {
            *declaration = rebind(declaration.clone());
        }
        let parent = table.parent_mut_unchecked();
        if let Some(original) = parent
            && let Some(detached) = tables.get(&original.id())
        {
            *parent = Some(detached.clone());
        }
    }
    rebind_comprehension_references(expr, &tables, &declarations)
}

/// Expression's DeclarationPtr traversal treats a comprehension as opaque. Rebind
/// its body and qualifier pointers explicitly, including conditions that open scopes.
pub(crate) fn rebind_comprehension_references(
    expr: Expression,
    tables: &HashMap<ObjId, SymbolTablePtr>,
    declarations: &HashMap<ObjId, DeclarationPtr>,
) -> Expression {
    let rebind = |declaration: DeclarationPtr| {
        declarations
            .get(&declaration.id())
            .cloned()
            .unwrap_or(declaration)
    };
    let expr = expr.descend_bi(&|mut comprehension: Comprehension| {
        comprehension.symbols = tables[&comprehension.symbols.id()].clone();
        comprehension.return_expression =
            rebind_comprehension_references(comprehension.return_expression, tables, declarations);
        comprehension.qualifiers = comprehension
            .qualifiers
            .into_iter()
            .map(|qualifier| match qualifier {
                ComprehensionQualifier::Generator { ptr } => {
                    ComprehensionQualifier::Generator { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::ExpressionGenerator { ptr } => {
                    ComprehensionQualifier::ExpressionGenerator { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::Letting { ptr } => {
                    ComprehensionQualifier::Letting { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::Condition(condition) => ComprehensionQualifier::Condition(
                    rebind_comprehension_references(condition, tables, declarations),
                ),
            })
            .collect();
        comprehension
    });
    expr.descend_bi(&rebind)
}

/// Rebind references in an expression, including the bodies and guards of nested comprehensions.
pub fn replace_declaration_ptrs_in_expr(
    expr: Expr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> Expr {
    let rewritten = expr
        // Replace each pointer at the use site. Recursing through a pointer
        // also rewrites the original declaration, so a local letting in the
        // parent can end up referring to the copy in a temporary solver model.
        .descend_bi(&|decl: DeclarationPtr| {
            if let Some(replacement) = replacements_by_id.get(&decl.id()) {
                return replacement.clone();
            }

            let name = decl.name().clone();
            replacements_by_name.get(&name).cloned().unwrap_or(decl)
        })
        .transform_bi(&|reference: Reference| {
            replace_reference(reference, replacements_by_id, replacements_by_name)
        });

    rewritten.transform_bi(&|mut comprehension: Comprehension| {
        let shadowed_names = comprehension.quantified_vars();
        let visible_replacements_by_name = replacements_by_name
            .iter()
            .filter(|(name, _)| !shadowed_names.contains(name))
            .map(|(name, declaration)| (name.clone(), declaration.clone()))
            .collect();

        comprehension.return_expression = replace_declaration_ptrs_in_expr(
            comprehension.return_expression,
            replacements_by_id,
            &visible_replacements_by_name,
        );
        for qualifier in &mut comprehension.qualifiers {
            if let ComprehensionQualifier::Condition(condition) = qualifier {
                *condition = replace_declaration_ptrs_in_expr(
                    condition.clone(),
                    replacements_by_id,
                    &visible_replacements_by_name,
                );
            }
        }

        comprehension
    })
}

/// Rebind references in a generator domain, including symbolic integer bounds.
pub fn replace_declaration_ptrs_in_domain(
    domain: DomainPtr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> DomainPtr {
    let mut rewritten = domain
        .transform_bi(&|expr: Expr| {
            replace_declaration_ptrs_in_expr(expr, replacements_by_id, replacements_by_name)
        })
        .transform_bi(&|reference: Reference| {
            replace_reference(reference, replacements_by_id, replacements_by_name)
        });

    // `Range<T>` does not participate in the generic biplate traversal, so recurse through
    // unresolved domain structure once to rewrite symbolic integer and enum bounds.
    rewrite_int_ranges_in_domain_ptr(&mut rewritten, replacements_by_id, replacements_by_name);

    rewritten
}

fn replace_reference(
    reference: Reference,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> Reference {
    let replacement = replacements_by_id
        .get(&reference.ptr().id())
        .cloned()
        .or_else(|| {
            let name = reference.name().clone();
            replacements_by_name.get(&name).cloned()
        });

    replacement.map(Reference::new).unwrap_or(reference)
}

fn rewrite_int_ranges_in_domain_ptr(
    domain: &mut DomainPtr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    let mut rewritten = domain.as_ref().clone();
    rewrite_int_ranges_in_domain(&mut rewritten, replacements_by_id, replacements_by_name);
    *domain = Moo::new(rewritten);
}

fn rewrite_int_ranges_in_domain(
    domain: &mut Domain,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    let Domain::Unresolved(unresolved) = domain else {
        return;
    };

    rewrite_int_ranges_in_unresolved_domain(
        Moo::make_mut(unresolved),
        replacements_by_id,
        replacements_by_name,
    );
}

fn rewrite_int_ranges_in_unresolved_domain(
    unresolved: &mut UnresolvedDomain,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    match unresolved {
        UnresolvedDomain::Int(ranges, _) => {
            for range in ranges {
                rewrite_int_range(range, replacements_by_id, replacements_by_name);
            }
        }
        // The collection is an ordinary expression, so quantified references inside it are
        // rewritten by the same walk that handles the rest of the comprehension body.
        UnresolvedDomain::IntFromValues(_) => {}
        UnresolvedDomain::Tuple(inner_domains, _) => {
            for inner_domain in inner_domains {
                rewrite_int_ranges_in_domain_ptr(
                    inner_domain,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Record(entries, _) => {
            for entry in entries {
                rewrite_int_ranges_in_domain_ptr(
                    &mut entry.value,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Variant(entries, _) => {
            for entry in entries {
                rewrite_int_ranges_in_domain_ptr(
                    &mut entry.value,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Matrix(inner, index_domains, _) => {
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
            for index_domain in index_domains {
                rewrite_int_ranges_in_domain_ptr(
                    index_domain,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Sequence(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Set(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::MSet(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_range(
                &mut attr.occurrence,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Function(attr, domain, codomain) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(domain, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(codomain, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Relation(attr, domains) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            for domain in domains {
                rewrite_int_ranges_in_domain_ptr(domain, replacements_by_id, replacements_by_name);
            }
        }
        UnresolvedDomain::Partition(attr, inner) => {
            rewrite_int_range(
                &mut attr.num_parts,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_range(&mut attr.part_len, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Permutation(attr, inner) => {
            rewrite_int_range(
                &mut attr.num_moved,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::EnumeratedType(_, ranges) => {
            for range in ranges {
                for_each_bound(range, |bound| {
                    bound.0 = replace_reference(
                        bound.0.clone(),
                        replacements_by_id,
                        replacements_by_name,
                    );
                });
            }
        }
        UnresolvedDomain::UnnamedType(_) => {}
        UnresolvedDomain::LettingApplication(call) => {
            for argument in &mut Moo::make_mut(call).arguments {
                if let crate::ast::LettingArgument::Domain(domain) = argument {
                    rewrite_int_ranges_in_domain_ptr(
                        domain,
                        replacements_by_id,
                        replacements_by_name,
                    );
                }
            }
        }
        UnresolvedDomain::Reference(_) => {}
    }
}

fn rewrite_int_range(
    range: &mut Range<IntVal>,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    for_each_bound(range, |v| {
        rewrite_int_value(v, replacements_by_id, replacements_by_name)
    });
}

fn for_each_bound<T>(range: &mut Range<T>, mut apply: impl FnMut(&mut T)) {
    match range {
        Range::Single(value) | Range::UnboundedL(value) | Range::UnboundedR(value) => apply(value),
        Range::Bounded(lower, upper) => {
            apply(lower);
            apply(upper);
        }
        Range::Unbounded => {}
    }
}

fn rewrite_int_value(
    int_val: &mut IntVal,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    match int_val {
        IntVal::Reference(reference) => {
            *reference =
                replace_reference(reference.clone(), replacements_by_id, replacements_by_name);
        }
        IntVal::Expr(expr) => {
            let rewritten = replace_declaration_ptrs_in_expr(
                (**expr).clone(),
                replacements_by_id,
                replacements_by_name,
            );
            *expr = Moo::new(rewritten);
        }
        IntVal::Const(_) => {}
    }
}
