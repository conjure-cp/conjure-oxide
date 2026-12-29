use crate::passes::comprehensions::membership::lower_membership_generator;
use conjure_cp::ast::{Expression as Expr, ReturnType, SymbolTable, Typeable};
use conjure_cp::rule_engine::{ApplicationResult, register_rule};

/// `{s.x | s <- {record {x=i} | i : D, P(i)}} ~~> {i | i : D, P(i)}`.
/// The record must include every generator, so no duplicate rows reappear.
/// Keep the constraints guarding derived fields when projecting solutions.
fn project_record_generator(expr: &Expr) -> ApplicationResult {
    use conjure_cp::ast::{
        AbstractLiteral, Atom, Moo,
        comprehension::{ComprehensionKind, ComprehensionQualifier as Q},
        letting::Substitution,
    };
    use conjure_cp::rule_engine::{ApplicationError::RuleNotApplicable, RuleEffect};
    use uniplate::Uniplate;
    let Expr::Comprehension(md, outer) = expr else {
        return Err(RuleNotApplicable);
    };
    let [Q::ExpressionGenerator { ptr }, rest @ ..] = outer.qualifiers.as_slice() else {
        return Err(RuleNotApplicable);
    };
    if rest.iter().any(|q| !matches!(q, Q::Condition(_))) {
        return Err(RuleNotApplicable);
    }
    let source = ptr.as_quantified_expr().ok_or(RuleNotApplicable)?;
    let projected = source
        .with_value_lettings(|source| {
            let Expr::Comprehension(_, inner) = source else {
                return None;
            };
            let Expr::AbstractLiteral(_, AbstractLiteral::Record(fields)) =
                &inner.return_expression
            else {
                return None;
            };
            if inner.kind != ComprehensionKind::Set
                || !inner.module_query
                || !inner.qualifiers.iter().all(|q| match q {
                    Q::Generator { ptr } => fields.iter().any(
                        |f| matches!(&f.value,Expr::Atomic(_,Atom::Reference(r)) if r.ptr()==ptr),
                    ),
                    Q::Condition(_) => true,
                    _ => false,
                })
            {
                return None;
            }
            let bindings = [(ptr.clone(), inner.return_expression.clone())];
            let subst = Substitution::new(inner.symbols.clone(), &bindings);
            let replace = |e: &Expr| {
                subst.expression(e).transform(&|e| {
                    if let Expr::RecordField(_, record, key) = &e
                        && let Expr::AbstractLiteral(_, AbstractLiteral::Record(entries)) =
                            record.as_ref()
                        && let Some(f) = entries.iter().find(|f| f.name == *key)
                    {
                        return f.value.clone();
                    }
                    e
                })
            };
            let mut result = inner.as_ref().clone();
            result.kind = outer.kind;
            result.module_query = outer.module_query;
            result.skip_operator = outer.skip_operator;
            result.return_expression = replace(&outer.return_expression);
            for q in rest {
                if let Q::Condition(guard) = q {
                    result.qualifiers.push(Q::Condition(replace(guard)));
                }
            }
            Some(Expr::Comprehension(md.clone(), Moo::new(result)))
        })
        .flatten()
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(projected))
}

/// Lower iteration over a set to finite-domain iteration guarded by membership.
///
/// Applies equally when the source is a compile-time constant (e.g. `i <- {1,2}`): the
/// `in`-membership condition this produces is exactly as correct there as for a decision-variable
/// source, and no other rule actually constant-folds a comprehension whose `ExpressionGenerator`
/// source is constant but whose return expression is not (every native/via-solver comprehension
/// expander explicitly declines to run at all while an `ExpressionGenerator` qualifier remains,
/// so a constant-sourced one that never reaches this rule would otherwise be stuck permanently,
/// surfacing much later as "top-level and must be flattened" once it reaches the solver adaptor
/// unexpanded -- this is exactly what `A subsetEq B` desugars into, `and([ i in B | i <- A ])`).
#[register_rule("Base", 8600, [Comprehension])]
fn lower_set_expression_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    if let Ok(projected) = project_record_generator(expr) {
        return Ok(projected);
    }
    lower_membership_generator(expr, |source| {
        matches!(source.return_type(), ReturnType::Set(_))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{
        Atom, DeclarationPtr, Domain, Metadata, Moo, Reference, SetAttr, SymbolTablePtr,
        comprehension::{ComprehensionBuilder, ComprehensionQualifier},
    };
    use conjure_cp::{domain_int, range};

    #[test]
    fn set_generator_becomes_domain_generator_with_membership_guard() {
        let parent = SymbolTablePtr::new();
        let set = DeclarationPtr::new_find(
            "set".into(),
            Domain::set(SetAttr::new_max_size(2), domain_int!(1..2)),
        );
        parent.write().insert(set.clone());

        let mut builder = ComprehensionBuilder::new(parent);
        builder =
            builder.expression_generator("element".into(), Expr::from(Reference::new(set.clone())));
        let old_ptr = builder
            .generator_symboltable()
            .read()
            .lookup_local(&"element".into())
            .unwrap();
        let comprehension = builder.with_return_value(Expr::from(Reference::new(old_ptr)));
        let rewritten = lower_set_expression_generator(
            &Expr::Comprehension(Metadata::new(), Moo::new(comprehension)),
            &SymbolTable::new(),
        )
        .unwrap()
        .new_expression;

        let Expr::Comprehension(_, rewritten) = rewritten else {
            conjure_cp::bug!("expected a comprehension");
        };
        let [
            ComprehensionQualifier::Generator { ptr },
            ComprehensionQualifier::Condition(Expr::In(_, member, source)),
        ] = rewritten.qualifiers.as_slice()
        else {
            conjure_cp::bug!("expected a domain generator followed by membership");
        };
        assert_eq!(ptr.domain(), Some(domain_int!(1..2)));
        assert_eq!(member.as_ref(), &Expr::from(Reference::new(ptr.clone())));
        assert_eq!(source.as_ref(), &Expr::from(Reference::new(set)));
        assert_eq!(
            rewritten.return_expression,
            Expr::from(Reference::new(ptr.clone()))
        );
    }

    #[test]
    fn constant_set_generator_becomes_domain_generator_with_membership_guard() {
        use conjure_cp::ast::{AbstractLiteral, Literal};

        let constant_set = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(vec![
                Literal::Int(1),
                Literal::Int(2),
            ]))),
        );

        let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new());
        builder = builder.expression_generator("element".into(), constant_set.clone());
        let old_ptr = builder
            .generator_symboltable()
            .read()
            .lookup_local(&"element".into())
            .unwrap();
        let comprehension = builder.with_return_value(Expr::from(Reference::new(old_ptr)));
        let rewritten = lower_set_expression_generator(
            &Expr::Comprehension(Metadata::new(), Moo::new(comprehension)),
            &SymbolTable::new(),
        )
        .expect("should lower a constant-sourced expression generator too")
        .new_expression;

        let Expr::Comprehension(_, rewritten) = rewritten else {
            conjure_cp::bug!("expected a comprehension");
        };
        let [
            ComprehensionQualifier::Generator { .. },
            ComprehensionQualifier::Condition(Expr::In(_, _, source)),
        ] = rewritten.qualifiers.as_slice()
        else {
            conjure_cp::bug!("expected a domain generator followed by membership");
        };
        assert_eq!(source.as_ref(), &constant_set);
    }

    #[test]
    fn or_skip_operator_with_a_constant_source_preserves_membership() {
        use conjure_cp::ast::{AbstractLiteral, Literal, ac_operators::ACOperatorKind};

        let constant_set = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Set(vec![
                Literal::Int(1),
                Literal::Int(2),
            ]))),
        );

        let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new());
        builder = builder.expression_generator("element".into(), constant_set);
        let old_ptr = builder
            .generator_symboltable()
            .read()
            .lookup_local(&"element".into())
            .unwrap();
        let mut comprehension = builder.with_return_value(Expr::from(Reference::new(old_ptr)));
        comprehension.skip_operator = Some(ACOperatorKind::Or);

        assert!(
            lower_set_expression_generator(
                &Expr::Comprehension(Metadata::new(), Moo::new(comprehension)),
                &SymbolTable::new(),
            )
            .is_ok()
        );
    }
}
