use conjure_cp::ast::letting::replace_reference;
use conjure_cp::ast::{
    AbstractLiteral, DeclarationPtr, Domain, Expression as Expr, Literal, Metadata, Moo, Range,
    ReturnType, SymbolTable, Typeable, comprehension::ComprehensionQualifier, eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use uniplate::Biplate;

/// Lower iteration over a sequence to iteration over its positions.
///
/// ```plain
/// [ e | t <- s ]
/// ~~>
/// [ e[t := (i, s(i))] | i : int(1..maxSize), i <= |s| ]
/// ```
///
/// A sequence is a function from `int(1..|s|)`, so iterating it yields `(position, value)` pairs
/// -- the same convention [`Domain::element_domain`] uses, and what a destructuring generator such
/// as `forAll (index, _) in s` expects.
#[register_rule("Base", 8600, [Comprehension])]
fn lower_sequence_expression_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(metadata, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some((index, old_ptr, source)) = comprehension
        .matching_generators(|source| {
            // Literal position/value pairs are handled directly by
            // matrix_generator_items, without introducing image lookups.
            (!matches!(
                source,
                Expr::AbstractLiteral(_, AbstractLiteral::Sequence(_))
            ) && matches!(source.return_type(), ReturnType::Sequence(_)))
            .then(|| source.clone())
        })
        .next()
    else {
        return Err(RuleNotApplicable);
    };

    // A given may retain an unbounded declared sequence domain after its concrete value is
    // supplied. Its literal length gives the exact position range, including an empty sequence.
    let position_domain = if let Some(Literal::AbstractLiteral(AbstractLiteral::Sequence(values))) =
        eval_constant(&source)
    {
        let last = values.len().try_into().map_err(|_| RuleNotApplicable)?;
        Range::Bounded(1, last)
    } else {
        let (attrs, domain) = source
            .domain_of()
            .and_then(|d| d.as_sequence())
            .ok_or(RuleNotApplicable)?;
        let positions = attrs
            .position_range(domain.length().ok())
            .resolve()
            .map_err(|_| RuleNotApplicable)?;
        if !positions.is_finite() {
            return Err(RuleNotApplicable);
        }
        positions
    };

    let position = DeclarationPtr::new_quantified(
        old_ptr.name().clone(),
        Domain::int_ground(vec![position_domain]),
    );
    let position_ref = Expr::from(conjure_cp::ast::Reference::new(position.clone()));
    let pair = Expr::AbstractLiteral(
        Metadata::new(),
        AbstractLiteral::Tuple(vec![
            position_ref.clone(),
            Expr::Image(
                Metadata::new(),
                Moo::new(source.clone()),
                Moo::new(position_ref.clone()),
            ),
        ]),
    );

    // References to the generator variable stand for the whole pair, so they are replaced
    // expression-for-expression rather than by rebinding the declaration.
    let substitute = |expr| replace_reference(expr, &old_ptr, &pair);
    let mut comprehension = comprehension.as_ref().clone();
    comprehension.symbols = comprehension.symbols.detach();
    comprehension.return_expression = substitute(comprehension.return_expression);
    comprehension.qualifiers = comprehension
        .qualifiers
        .into_iter()
        .map(|qualifier| qualifier.transform_bi(&substitute))
        .collect();

    let within_length = Expr::Leq(
        Metadata::new(),
        Moo::new(position_ref),
        Moo::new(Expr::Card(Metadata::new(), Moo::new(source))),
    );
    comprehension.qualifiers.splice(
        index..=index,
        [
            ComprehensionQualifier::Generator {
                ptr: position.clone(),
            },
            ComprehensionQualifier::Condition(within_length),
        ],
    );
    comprehension.symbols.write().update_insert(position);

    Ok(RuleEffect::pure(Expr::Comprehension(
        metadata.clone(),
        Moo::new(comprehension),
    )))
}
