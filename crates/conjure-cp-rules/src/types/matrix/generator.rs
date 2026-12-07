use conjure_cp::ast::{
    AbstractLiteral, Atom, DeclarationPtr, DomainPtr, Expression as Expr, Metadata, Moo, Reference,
    SymbolTable, comprehension::ComprehensionQualifier,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use uniplate::{Biplate, Uniplate};

/// Iterate a one-dimensional matrix by its indices, preserving its actual elements.
#[register_rule("Base", 8600, [Comprehension])]
fn lower_matrix_expression_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };
    // Substituting into a later generator's dependent domain needs separate handling.
    if comprehension
        .qualifiers
        .iter()
        .filter(|qualifier| !matches!(qualifier, ComprehensionQualifier::Condition(_)))
        .count()
        != 1
    {
        return Err(RuleNotApplicable);
    }
    if has_embedded_domain(&comprehension.return_expression)
        || comprehension.qualifiers.iter().any(|qualifier| {
            matches!(qualifier, ComprehensionQualifier::Condition(condition) if has_embedded_domain(condition))
        })
    {
        return Err(RuleNotApplicable);
    }
    let (index, old_ptr, source, index_domain) = comprehension
        .qualifiers
        .iter()
        .enumerate()
        .find_map(|(index, qualifier)| {
            let ComprehensionQualifier::ExpressionGenerator { ptr } = qualifier else {
                return None;
            };
            let source = ptr.as_quantified_expr()?;
            let (source, index_domain) = indexed_source(&source)?;
            Some((index, ptr.clone(), source, index_domain))
        })
        .ok_or(RuleNotApplicable)?;

    let index_ptr = DeclarationPtr::new_quantified(old_ptr.name().clone(), index_domain);
    let value = Expr::SafeIndex(
        Metadata::new(),
        Moo::new(source),
        vec![Expr::from(Reference::new(index_ptr.clone()))],
    );
    let replace_reference = |expression: Expr| {
        expression.transform(&|candidate| match candidate {
            Expr::Atomic(_, Atom::Reference(reference)) if reference.ptr() == &old_ptr => {
                value.clone()
            }
            other => other,
        })
    };
    let mut comprehension = comprehension.as_ref().clone();
    comprehension.symbols = comprehension.symbols.detach();
    comprehension.return_expression = replace_reference(comprehension.return_expression);
    comprehension.qualifiers = comprehension
        .qualifiers
        .into_iter()
        .map(|qualifier| qualifier.transform_bi(&replace_reference))
        .collect();
    comprehension.qualifiers[index] = ComprehensionQualifier::Generator {
        ptr: index_ptr.clone(),
    };
    comprehension.symbols.write().update_insert(index_ptr);
    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(comprehension),
    )))
}

/// Follow a source letting before indexing its matrix value.
fn indexed_source(source: &Expr) -> Option<(Expr, DomainPtr)> {
    if let Expr::Atomic(_, Atom::Reference(reference)) = source
        && let Some(result) = reference.with_resolved_expression(indexed_source)
    {
        return result;
    }
    let indices = conjure_cp::ast::matrix::bound_index_domains_of_expr(source)?;
    let [index] = indices.as_slice() else {
        return None;
    };
    index.length().ok()?;
    Some((source.clone(), index.clone().into()))
}

/// Domain bounds need substitution beyond the expression traversal used here.
fn has_embedded_domain(expression: &Expr) -> bool {
    expression.any_expression(|candidate| match candidate {
        Expr::Comprehension(..)
        | Expr::InDomain(..)
        | Expr::TypeAnnotation(..)
        | Expr::DomainAnnotation(..) => true,
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(_, domain)) => {
            domain.as_ground().is_none()
        }
        _ => false,
    })
}
