use crate::passes::comprehensions::expansion::{
    replace_declaration_ptrs_in_domain, replace_declaration_ptrs_in_expr,
};
use conjure_cp::ast::serde::HasId;
use conjure_cp::ast::{
    Atom, DeclarationPtr, Expression as Expr, Metadata, Moo, comprehension::ComprehensionQualifier,
};
use conjure_cp::collections::{HashMap, HashMapExt};
use conjure_cp::rule_engine::{ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect};

/// Iterate over the element domain, guarding each value by membership in the source.
pub(crate) fn lower_membership_generator(
    expr: &Expr,
    accepts: impl Fn(&Expr) -> bool,
) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some((index, old_ptr, source)) =
        comprehension
            .qualifiers
            .iter()
            .enumerate()
            .find_map(|(index, qualifier)| {
                let ComprehensionQualifier::ExpressionGenerator { ptr } = qualifier else {
                    return None;
                };
                let source = ptr.as_quantified_expr()?;
                accepts(&source).then(|| (index, ptr.clone(), source.clone()))
            })
    else {
        return Err(RuleNotApplicable);
    };

    let element_domain = source
        .domain_of()
        .and_then(|domain| domain.element_domain())
        .ok_or(RuleNotApplicable)?;
    let replacement = DeclarationPtr::new_quantified(old_ptr.name().clone(), element_domain);
    let membership = Expr::In(
        Metadata::new(),
        Moo::new(Expr::Atomic(
            Metadata::new(),
            Atom::new_ref(replacement.clone()),
        )),
        Moo::new(source),
    );

    let mut comprehension = comprehension.as_ref().clone();
    comprehension.symbols = comprehension.symbols.detach();
    // Each later qualifier sees the declarations introduced before it. If its
    // domain or source changes, rebind its uses in the remainder as well.
    let mut replacements = HashMap::from_iter([(old_ptr.id(), replacement.clone())]);
    let by_name = HashMap::new();
    for qualifier in &mut comprehension.qualifiers[index + 1..] {
        let (ptr, updated) = match qualifier {
            ComprehensionQualifier::Generator { ptr } => {
                let domain = ptr.domain().ok_or(RuleNotApplicable)?;
                if domain.as_ground().is_some() {
                    continue;
                }
                let updated =
                    replace_declaration_ptrs_in_domain(domain.clone(), &replacements, &by_name);
                if updated == domain {
                    continue;
                }
                let decl = DeclarationPtr::new_quantified(ptr.name().clone(), updated);
                (ptr, decl)
            }
            ComprehensionQualifier::ExpressionGenerator { ptr } => {
                let source = (*ptr.as_quantified_expr().ok_or(RuleNotApplicable)?).clone();
                let updated =
                    replace_declaration_ptrs_in_expr(source.clone(), &replacements, &by_name);
                if updated == source {
                    continue;
                }
                let decl = DeclarationPtr::new_quantified_expr(ptr.name().clone(), updated);
                (ptr, decl)
            }
            ComprehensionQualifier::Condition(guard) => {
                *guard = replace_declaration_ptrs_in_expr(guard.clone(), &replacements, &by_name);
                continue;
            }
        };
        replacements.insert(ptr.id(), updated.clone());
        comprehension.symbols.write().update_insert(updated.clone());
        *ptr = updated;
    }
    comprehension.return_expression =
        replace_declaration_ptrs_in_expr(comprehension.return_expression, &replacements, &by_name);
    comprehension.qualifiers.splice(
        index..=index,
        [
            ComprehensionQualifier::Generator {
                ptr: replacement.clone(),
            },
            ComprehensionQualifier::Condition(membership),
        ],
    );
    comprehension.symbols.write().update_insert(replacement);

    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(comprehension),
    )))
}
