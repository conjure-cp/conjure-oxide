use crate::shared::representation_prelude::*;
use conjure_cp::ast::ac_operators::ACOperatorKind;
use conjure_cp::ast::comprehension::ComprehensionBuilder;
use conjure_cp::ast::{
    Domain, GroundDomain, JectivityAttr, Moo, PartialityAttr, Range, Reference, RelAttr,
    SymbolTablePtr,
};

register_representation!(
    FunctionAsRelation("as_relation")
    struct State<T> {
        /// The graph contains exactly the defined (key, value) pairs.
        /// For a total function, its fixed size and unique keys ensure that
        /// every key has an image. Image lookup reads this relation directly.
        pub relation_decl: T,
        /// Every codomain value, used by the surjective structural constraint.
        pub codomain_values: Moo<Vec<Literal>>,
        /// Jectivity to enforce structurally.
        pub jectivity: JectivityAttr
    }
    impl State<DeclarationPtr> {
        pub fn relation_expr(&self) -> Expression {
            Reference::new(self.relation_decl.clone()).into()
        }

    }
    fn init(dom: DomainPtr) -> Result<State<DomainPtr>, ReprInitError> {
        let domain_err = |msg: &str| ReprInitError::UnsupportedDomain(
            dom.clone(),
            FunctionAsRelation::NAME,
            String::from(msg),
        );
        let Some(GroundDomain::Function(attr, domain, codomain)) = dom.as_ground() else {
            return Err(domain_err("expected a ground function domain"));
        };

        // A total function's graph has exactly one entry per domain element; fixing the
        // relation's size this tightly (rather than leaving it open) is what lets a single
        // "no duplicate keys" structural constraint below double as the totality check too
        // (exactly `|domain|` distinct keys drawn from a `|domain|`-sized key domain must, by
        // pigeonhole, cover every domain element).
        let relation_size = match attr.partiality {
            PartialityAttr::Total => {
                let n = domain.length()
                    .map_err(|e| domain_err(&format!("could not determine the domain size of a total function: {e}")))?;
                let n = i32::try_from(n).map_err(|_| domain_err("function domain is too large"))?;
                Range::Single(n)
            }
            PartialityAttr::Partial => attr.size.clone(),
        };

        let surjective = matches!(attr.jectivity, JectivityAttr::Surjective | JectivityAttr::Bijective);
        let codomain_values = if surjective {
            codomain.values()
                .map_err(|e| domain_err(&format!("could not enumerate function codomain: {e}")))?
                .collect()
        } else {
            vec![]
        };
        let relation_decl = Domain::relation(
            RelAttr { representation: None, size: relation_size, binary: vec![] },
            vec![domain.clone().into(), codomain.clone().into()],
        );

        Ok(State {
            relation_decl,
            codomain_values: Moo::new(codomain_values),
            jectivity: attr.jectivity.clone(),
        })
    }
    fn structural(state: &State<DeclarationPtr>) -> Vec<Expression> {
        let rel = state.relation_expr();

        // Every representable relation value must be a well-formed function: no two entries
        // share a key with different values.
        let mut constraints = vec![forall_pairs(&rel, |i, j| {
            Expression::Imply(
                Metadata::new(),
                Moo::new(Expression::Eq(
                    Metadata::new(),
                    Moo::new(tuple_index(i, 1)),
                    Moo::new(tuple_index(j, 1)),
                )),
                Moo::new(Expression::Eq(
                    Metadata::new(),
                    Moo::new(tuple_index(i, 2)),
                    Moo::new(tuple_index(j, 2)),
                )),
            )
        })];

        if matches!(
            state.jectivity,
            JectivityAttr::Injective | JectivityAttr::Bijective
        ) {
            constraints.push(forall_pairs(&rel, |i, j| {
                Expression::Imply(
                    Metadata::new(),
                    Moo::new(Expression::Neq(
                        Metadata::new(),
                        Moo::new(tuple_index(i, 1)),
                        Moo::new(tuple_index(j, 1)),
                    )),
                    Moo::new(Expression::Neq(
                        Metadata::new(),
                        Moo::new(tuple_index(i, 2)),
                        Moo::new(tuple_index(j, 2)),
                    )),
                )
            }));
        }

        // Several keys can map to the same value. Choosing one as a witness
        // would enumerate that function once per choice of key.
        for value in state.codomain_values.iter() {
            constraints.push(exists_entry(&rel, |entry| Expression::Eq(
                Metadata::new(),
                Moo::new(tuple_index(entry, 2)),
                Moo::new(value.clone().into()),
            )));
        }

        constraints
    }
    fn down(state: &State<DomainPtr>, value: Literal) -> Result<State<Literal>, ReprDownError> {
        let Literal::AbstractLiteral(AbstractLiteral::Function(pairs)) = value else {
            return Err(ReprDownError::BadValue(value, String::from("expected a function literal")));
        };

        let pairs = conjure_cp::ast::distinct_mappings(pairs)
            .map_err(|pairs| ReprDownError::BadValue(AbstractLiteral::Function(pairs).into(), "function literal has conflicting images".into()))?;
        for target in state.codomain_values.iter() {
            if !pairs.iter().any(|(_, image)| image.essence_eq(target)) {
                return Err(ReprDownError::BadValue(
                    AbstractLiteral::Function(pairs).into(),
                    format!("function is not surjective: no key maps to {target}"),
                ));
            }
        }

        let tuples = pairs.into_iter().map(|(key, value)| vec![key, value]).collect();
        Ok(State {
            relation_decl: Literal::AbstractLiteral(AbstractLiteral::Relation(tuples)),
            codomain_values: state.codomain_values.clone(),
            jectivity: state.jectivity.clone(),
        })
    }
    fn up(state: State<Literal>) -> Literal {
        let Literal::AbstractLiteral(AbstractLiteral::Relation(tuples)) = state.relation_decl else {
            bug!("expected a function-as-relation value to be a relation, got {}", state.relation_decl)
        };
        let pairs = tuples
            .into_iter()
            .map(|fields| {
                let [key, value] = <[Literal; 2]>::try_from(fields).unwrap_or_else(|fields| {
                    bug!("expected a binary relation tuple, got {} elements", fields.len())
                });
                (key, value)
            })
            .collect();
        Literal::AbstractLiteral(AbstractLiteral::Function(pairs))
    }
);

/// A one-based index into a tuple-valued expression, e.g. `e[1]`.
fn tuple_index(e: &Expression, index: i32) -> Expression {
    Expression::SafeIndex(Metadata::new(), Moo::new(e.clone()), vec![index.into()])
}

/// Looks up a just-inserted quantified variable's declaration by name.
fn quantified_ref(symbols: &SymbolTablePtr, name: &Name) -> Expression {
    let decl = symbols
        .read()
        .lookup(name)
        .unwrap_or_else(|| bug!("expected a quantified variable {name} to be in scope"));
    Reference::new(decl).into()
}

/// `exists e in &collection . body(e)`, built directly for the same reason as [`forall_pairs`].
pub(super) fn exists_entry(
    collection: &Expression,
    body: impl FnOnce(&Expression) -> Expression,
) -> Expression {
    let name = Name::user("e");
    let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new())
        .expression_generator(name.clone(), collection.clone());
    let symbols = builder.return_expr_symboltable();
    let return_expr = body(&quantified_ref(&symbols, &name));

    let mut comprehension = builder.with_return_value(return_expr);
    comprehension.skip_operator = Some(ACOperatorKind::Or);
    let wrapped = Expression::Comprehension(Metadata::new(), Moo::new(comprehension));
    Expression::Or(Metadata::new(), Moo::new(wrapped))
}

/// A one-based index into a tuple-valued expression, e.g. `e[1]`.
pub(super) fn tuple_field(e: &Expression, index: i32) -> Expression {
    tuple_index(e, index)
}

/// `forAll i, j in &collection . body(i, j)`, built directly rather than via `essence_expr!`
/// (which cannot build quantifier/aggregate expressions: they need a symbol table for the bound
/// variable, which the macro does not provide).
fn forall_pairs(
    collection: &Expression,
    body: impl FnOnce(&Expression, &Expression) -> Expression,
) -> Expression {
    let i_name = Name::user("i");
    let j_name = Name::user("j");
    let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new())
        .expression_generator(i_name.clone(), collection.clone())
        .expression_generator(j_name.clone(), collection.clone());
    let symbols = builder.return_expr_symboltable();
    let i_ref = quantified_ref(&symbols, &i_name);
    let j_ref = quantified_ref(&symbols, &j_name);
    let return_expr = body(&i_ref, &j_ref);

    let mut comprehension = builder.with_return_value(return_expr);
    comprehension.skip_operator = Some(ACOperatorKind::And);
    let wrapped = Expression::Comprehension(Metadata::new(), Moo::new(comprehension));
    Expression::And(Metadata::new(), Moo::new(wrapped))
}
