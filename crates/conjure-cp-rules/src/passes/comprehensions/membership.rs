use crate::passes::comprehensions::expansion::{
    replace_declaration_ptrs_in_domain, replace_declaration_ptrs_in_expr,
};
use conjure_cp::ast::serde::HasId;
use conjure_cp::ast::{
    Atom, DeclarationPtr, Expression as Expr, Metadata, Moo, SymbolTablePtr,
    ac_operators::ACOperatorKind,
    comprehension::{Comprehension, ComprehensionKind, ComprehensionQualifier},
};
use conjure_cp::collections::{HashMap, HashMapExt};
use conjure_cp::rule_engine::{ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect};

/// Iterate over the element domain, guarding each value by membership in the source.
pub(crate) fn lower_membership_generator(
    expr: &Expr,
    accepts: impl Fn(&Expr) -> bool,
) -> ApplicationResult {
    lower_guarded_membership_generator(expr, accepts, |_| None)
}

/// Require the source to be defined for each assignment that reaches this generator.
/// An undefined source would otherwise look like an empty collection.
pub(crate) fn lower_guarded_membership_generator(
    expr: &Expr,
    accepts: impl Fn(&Expr) -> bool,
    guard: impl FnOnce(&Expr) -> Option<Expr>,
) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some((index, old_ptr, ())) = comprehension
        .matching_generators(|source| accepts(source).then_some(()))
        .next()
    else {
        return Err(RuleNotApplicable);
    };

    // Match through aliases, but keep the original source in the guard.
    // A parameter's declared domain can be tighter than the inferred literal domain.
    let element_domain = old_ptr.domain().ok_or(RuleNotApplicable)?;
    let source = old_ptr
        .as_quantified_expr()
        .ok_or(RuleNotApplicable)?
        .clone();
    let replacement = DeclarationPtr::new_quantified(old_ptr.name().clone(), element_domain);
    let member = Moo::new(Expr::Atomic(
        Metadata::new(),
        Atom::new_ref(replacement.clone()),
    ));
    let valid = guard(&source).map(|check| check_before(comprehension, index, check));
    let source = Moo::new(source);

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
            ComprehensionQualifier::Letting { ptr } => {
                let value = ptr.as_value_letting().ok_or(RuleNotApplicable)?.clone();
                let updated = replace_declaration_ptrs_in_expr(value, &replacements, &by_name);
                let decl = DeclarationPtr::new_value_letting(ptr.name().clone(), updated);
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
    let mut qualifiers = vec![ComprehensionQualifier::Generator {
        ptr: replacement.clone(),
    }];
    if matches!(
        source.try_return_type(),
        Some(conjure_cp::ast::ReturnType::MSet(_))
    ) {
        let bound = Expr::Freq(Metadata::new(), source, member);
        let max = bound
            .domain_of()
            .and_then(|d| d.resolve().ok())
            .and_then(|d| {
                let conjure_cp::ast::GroundDomain::Int(ranges, _) = d.as_ref() else {
                    return None;
                };
                ranges.last()?.high().copied()
            })
            .ok_or(RuleNotApplicable)?;
        let name = comprehension.symbols.write().gen_sym();
        let repeat = DeclarationPtr::new_quantified(
            name,
            conjure_cp::ast::Domain::int(vec![conjure_cp::ast::Range::Bounded(1, max)]),
        );
        let index = Expr::from(conjure_cp::ast::Reference::new(repeat.clone()));
        comprehension.symbols.write().update_insert(repeat.clone());
        qualifiers.push(ComprehensionQualifier::Generator { ptr: repeat });

        qualifiers.push(ComprehensionQualifier::Condition(Expr::Leq(
            Metadata::new(),
            Moo::new(index),
            Moo::new(bound),
        )));
    } else {
        qualifiers.push(ComprehensionQualifier::Condition(Expr::In(
            Metadata::new(),
            member,
            source,
        )));
    }
    comprehension.qualifiers.splice(index..=index, qualifiers);
    comprehension.symbols.write().update_insert(replacement);

    let result = Expr::Comprehension(metadata.clone(), Moo::new(comprehension));
    Ok(RuleEffect::pure(match valid {
        Some(valid) => Expr::Bubble(Metadata::new(), Moo::new(result), Moo::new(valid)),
        None => result,
    }))
}

/// Quantify the source check over the preceding generators and guards only.
fn check_before(comp: &Comprehension, index: usize, check: Expr) -> Expr {
    if index == 0 {
        return check;
    }
    let mut prefix = comp.clone();
    prefix.qualifiers.truncate(index);
    // The native expander binds every local declaration, including any later
    // tuple patterns we would leave behind by just truncating the qualifiers.
    prefix.symbols = comp
        .symbols()
        .parent()
        .clone()
        .map(SymbolTablePtr::with_parent)
        .unwrap_or_default();
    for qualifier in &prefix.qualifiers {
        if let ComprehensionQualifier::Generator { ptr }
        | ComprehensionQualifier::ExpressionGenerator { ptr } = qualifier
        {
            prefix.symbols.write().insert(ptr.clone());
        }
    }
    prefix.return_expression = check;
    prefix.kind = ComprehensionKind::Matrix;
    prefix.skip_operator = Some(ACOperatorKind::And);
    Expr::And(
        Metadata::new(),
        Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(prefix))),
    )
}
