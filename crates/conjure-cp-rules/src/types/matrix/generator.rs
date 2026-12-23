use conjure_cp::ast::{
    AbstractLiteral, Atom, DeclarationKind, DeclarationPtr, Domain, DomainPtr, Expression as Expr,
    Metadata, Moo, Range, Reference, SymbolTable,
    ac_operators::ACOperatorKind,
    comprehension::{
        Comprehension, ComprehensionKind, ComprehensionQualifier,
        scope::detach_comprehension_scopes,
    },
};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use uniplate::{Biplate, Uniplate};

/// An expanded source supplies a guard for each potential index.
struct Filter {
    guards: Expr,
    defined: Option<Expr>,
    symbols: SymbolTable,
}

/// Iterate over the first axis of a matrix, keeping the labels on each row.
/// `[sum(row) | row <- m] ~~> [sum(m[i,..]) | i : indexDomain(m,1)]` for a two-dimensional m.
/// `[f(x,y) | x : D, y <- m] ~~> [f(x,m[i]) | x : D, i : indexDomain(m)]`.
/// `[f(y) | y <- [v[i] | i : D, g[i]]] ~~> [f(v[i]) | i : D, g[i]]`.
#[register_rule("Base", 8600, [Comprehension])]
fn lower_matrix_expression_generator(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };
    if !comprehension
        .qualifiers
        .iter()
        .any(|q| matches!(q, ComprehensionQualifier::ExpressionGenerator { .. }))
    {
        return Err(RuleNotApplicable);
    }
    // Substitution cannot reach nested generator domains or their local
    // declarations. In that case keep the element as a local letting.
    // `[[x+j | j:D] | x <- m] ~~> [[x+j | j:D] | k:I, letting x be m[k]]`.
    let nested = has_embedded_domain(&comprehension.return_expression)
        || comprehension.qualifiers.iter().any(|qualifier| {
            matches!(qualifier, ComprehensionQualifier::Condition(condition) if has_embedded_domain(condition))
        });
    let detached;
    let comprehension = if nested {
        detached = detach_comprehension_scopes(expr.clone());
        let Expr::Comprehension(_, inner) = &detached else {
            return Err(RuleNotApplicable);
        };
        inner
    } else {
        comprehension
    };
    let (index, old_ptr, (source, index_domain, mut filter)) = comprehension
        .matching_generators(|source| indexed_source(source, symbols))
        .next_back()
        .ok_or(RuleNotApplicable)?;

    // Work backwards so that substitution reaches any uses in later matrix sources.
    // A dependent domain still needs substitution inside the declaration itself.
    for qualifier in &comprehension.qualifiers[index + 1..] {
        match qualifier {
            ComprehensionQualifier::Letting { .. } | ComprehensionQualifier::Condition(_) => {}
            ComprehensionQualifier::Generator { ptr }
                if ptr.domain().is_some_and(|d| d.as_ground().is_some()) => {}
            _ => return Err(RuleNotApplicable),
        }
    }

    // Check the source once for each binding that reaches this generator.
    // A later filter can skip its entries, but cannot make the source defined.
    let defined = match &mut filter {
        Some(filter) => filter.defined.take(),
        None => super::bubble::generator_guard(&source)?,
    };
    let guard = defined.map(|condition| {
        if index == 0 {
            return condition;
        }
        let mut prefix = comprehension.as_ref().clone();
        prefix.qualifiers.truncate(index);
        prefix.return_expression = condition;
        prefix.kind = ComprehensionKind::Matrix;
        prefix.skip_operator = Some(ACOperatorKind::And);
        Expr::And(
            Metadata::new(),
            Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(prefix))),
        )
    });
    let name = if nested {
        comprehension.symbols.write().gen_sym()
    } else {
        old_ptr.name().clone()
    };
    let index_ptr = DeclarationPtr::new_quantified(name, index_domain);
    let position = Expr::from(Reference::new(index_ptr.clone()));
    let value = if let Some((_, axes)) = old_ptr.domain().and_then(|d| d.as_matrix()) {
        let mut selectors = vec![Some(position)];
        selectors.resize(axes.len() + 1, None);
        Expr::SafeSlice(Metadata::new(), Moo::new(source), selectors)
    } else {
        Expr::SafeIndex(Metadata::new(), Moo::new(source), vec![position])
    };
    let mut comprehension = comprehension.as_ref().clone();
    if nested {
        let mut ptr = old_ptr;
        let _ = ptr.replace_kind(DeclarationKind::ValueLetting(value, None));
        comprehension
            .qualifiers
            .insert(index + 1, ComprehensionQualifier::Letting { ptr });
    } else {
        let replace_reference = |expression: Expr| {
            expression.transform(&|candidate| match candidate {
                Expr::Atomic(_, Atom::Reference(reference)) if reference.ptr() == &old_ptr => {
                    value.clone()
                }
                other => other,
            })
        };
        comprehension.symbols = comprehension.symbols.detach();
        comprehension.return_expression = replace_reference(comprehension.return_expression);
        comprehension.qualifiers = comprehension
            .qualifiers
            .into_iter()
            .map(|qualifier| qualifier.transform_bi(&replace_reference))
            .collect();
    }
    comprehension.qualifiers[index] = ComprehensionQualifier::Generator {
        ptr: index_ptr.clone(),
    };
    let updated = filter.map(|filter| {
        let condition = Expr::SafeIndex(
            Metadata::new(),
            Moo::new(filter.guards),
            vec![Expr::from(Reference::new(index_ptr.clone()))],
        );
        comprehension
            .qualifiers
            .insert(index + 1, ComprehensionQualifier::Condition(condition));
        filter.symbols
    });
    comprehension.symbols.write().update_insert(index_ptr);
    let result = Expr::Comprehension(metadata.clone(), Moo::new(comprehension));
    let result = match guard {
        Some(condition) => Expr::Bubble(Metadata::new(), Moo::new(result), Moo::new(condition)),
        None => result,
    };
    Ok(match updated {
        Some(symbols) => RuleEffect::with_symbols(result, symbols),
        None => RuleEffect::pure(result),
    })
}

/// Generator sources live in declarations, so the rewriter does not visit
/// a comprehension inside one. Lower one matrix generator per step and
/// preserve any definedness checks on the source.
pub(crate) fn lower_nested_generators(
    mut comp: Moo<Comprehension>,
    symbols: &mut SymbolTable,
    checks: &mut Vec<Expr>,
) -> Option<Moo<Comprehension>> {
    while comp
        .qualifiers
        .iter()
        .any(|q| matches!(q, ComprehensionQualifier::ExpressionGenerator { .. }))
    {
        let source = Expr::Comprehension(Metadata::new(), comp);
        let lowered = lower_matrix_expression_generator(&source, symbols).ok()?;
        let result = match lowered.new_expression {
            Expr::Bubble(_, inner, condition) => {
                checks.push(Moo::unwrap_or_clone(condition));
                Moo::unwrap_or_clone(inner)
            }
            other => other,
        };
        let Expr::Comprehension(_, inner) = result else {
            return None;
        };
        symbols.extend(lowered.symbols);
        comp = inner;
    }
    Some(comp)
}

/// Recover the finite outer index domain of a matrix generator.
fn indexed_source(
    source: &Expr,
    symbols: &SymbolTable,
) -> Option<(Expr, DomainPtr, Option<Filter>)> {
    use crate::passes::comprehensions::expansion::matrix_generator_items;
    if let Some(matrix) = matrix_generator_items(source, symbols) {
        let len = i32::try_from(matrix.items.len()).ok()?;
        let defined = (!matrix.checks.is_empty())
            .then(|| Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(matrix.checks))));
        let (guards, values): (Vec<_>, Vec<_>) =
            matrix.items.into_iter().map(|[g, v]| (g, v)).unzip();
        let filter = Filter {
            guards: into_matrix_expr!(guards),
            defined,
            symbols: matrix.symbols,
        };
        return Some((
            into_matrix_expr!(values),
            Domain::int(vec![Range::Bounded(1, len)]),
            Some(filter),
        ));
    }
    // Iterating over rows of a literal only needs the outer labels.
    // The common width can still depend on a decision.
    if let Some(index) = source.with_resolved(|value| {
        let (rows, axis) = value.unwrap_matrix_unchecked_ref()?;
        let axis = conjure_cp::ast::matrix::bound_index_domain_from_length(
            axis.resolve().ok()?,
            rows.len(),
        );
        axis.length().ok()?;
        Some(axis)
    })? {
        return Some((source.clone(), index.into(), None));
    }
    let indices = conjure_cp::ast::matrix::bound_index_domains_of_expr(source)?;
    let index = indices.first()?;
    index.length().ok()?;
    Some((source.clone(), index.clone().into(), None))
}

/// These nodes hold declarations outside ordinary expression traversal.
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
