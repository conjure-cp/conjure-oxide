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
    let mut rewritten = domain;
    visit_domain(
        &mut rewritten,
        &mut |e| {
            *e = replace_declaration_ptrs_in_expr(
                e.clone(),
                replacements_by_id,
                replacements_by_name,
            )
        },
        &mut |r| *r = replace_reference(r.clone(), replacements_by_id, replacements_by_name),
    );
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

/// Visit the expressions and references stored in a domain. Ranges and
/// fields containing domains are outside the ordinary expression traversal.
pub(crate) fn visit_domain(
    domain: &mut DomainPtr,
    expression: &mut impl FnMut(&mut Expression),
    reference: &mut impl FnMut(&mut Reference),
) {
    use UnresolvedDomain as D;
    if domain.as_ground().is_some() {
        return;
    }
    let Domain::Unresolved(domain) = Moo::make_mut(domain) else {
        return;
    };
    let mut int = |v: &mut IntVal| match v {
        IntVal::Reference(r) => reference(r),
        IntVal::Expr(e) => expression(Moo::make_mut(e)),
        IntVal::Const(_) => {}
    };
    match Moo::make_mut(domain) {
        D::Int(ranges, _) => {
            for range in ranges {
                for_each_bound(range, &mut int);
            }
        }
        D::EnumeratedType(_, ranges) => {
            for range in ranges {
                for_each_bound(range, |bound| reference(&mut bound.0));
            }
        }
        D::Tuple(ds, _) => {
            for d in ds {
                visit_domain(d, expression, reference);
            }
        }
        D::Record(fields, _) | D::Variant(fields, _) => {
            for field in fields {
                visit_domain(&mut field.value, expression, reference);
            }
        }
        D::Matrix(d, axes, _) => {
            visit_domain(d, expression, reference);
            for axis in axes {
                visit_domain(axis, expression, reference);
            }
        }
        D::Sequence(attr, d) => {
            for_each_bound(&mut attr.size, &mut int);
            visit_domain(d, expression, reference);
        }
        D::Set(attr, d) => {
            for_each_bound(&mut attr.size, &mut int);
            visit_domain(d, expression, reference);
        }
        D::MSet(attr, d) => {
            for_each_bound(&mut attr.size, &mut int);
            for_each_bound(&mut attr.occurrence, &mut int);
            visit_domain(d, expression, reference);
        }
        D::Function(attr, from, to) => {
            for_each_bound(&mut attr.size, &mut int);
            visit_domain(from, expression, reference);
            visit_domain(to, expression, reference);
        }
        D::Relation(attr, ds) => {
            for_each_bound(&mut attr.size, &mut int);
            for d in ds {
                visit_domain(d, expression, reference);
            }
        }
        D::Partition(attr, d) => {
            for_each_bound(&mut attr.num_parts, &mut int);
            for_each_bound(&mut attr.part_len, &mut int);
            visit_domain(d, expression, reference);
        }
        D::Permutation(attr, d) => {
            for_each_bound(&mut attr.num_moved, &mut int);
            visit_domain(d, expression, reference);
        }
        D::LettingApplication(call) => {
            use crate::ast::LettingArgument;
            let call = Moo::make_mut(call);
            reference(&mut call.function);
            for argument in call.arguments.iter_mut().chain(&mut call.captures) {
                match argument {
                    LettingArgument::Domain(d) => visit_domain(d, expression, reference),
                    LettingArgument::Value(e) => expression(e),
                }
            }
        }
        D::Reference(r) | D::UnnamedType(r) => reference(r),
        D::IntFromValues(e) => expression(Moo::make_mut(e)),
    }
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
