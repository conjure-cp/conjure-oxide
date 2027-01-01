use super::keyword_checks::{is_builtin_operator, is_keyword_identifier};
use super::members::Declaration;
use super::parameterised::Argument;
use super::util::named_children;
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::FatalParseError;
use crate::expression::parse_expression;
use crate::parser::ParseContext;
use crate::util::TypecheckingContext;
use crate::{RecoverableParseError, child};
use conjure_cp_core::ast::Typeable;
use conjure_cp_core::ast::{
    Atom, BinaryAttr, DeclarationPtr, Domain, DomainPtr, EnumVariantVal, Expression, Field,
    FuncAttr, IntVal, JectivityAttr, Literal, MSetAttr, Moo, Name, PartialityAttr, PartitionAttr,
    PermutationAttr, Range, Reference, RelAttr, SequenceAttr, SetAttr,
};
use tree_sitter::Node;

use crate::field;

/// Collect declarations in the same pass as their types. A parameterised
/// domain's labels belong to its definition scope, not its parameter scope.
pub(super) fn domain_definition(
    ctx: &mut ParseContext,
    node: Node,
    declarations: &mut Vec<Declaration>,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut inner = ctx.with_new_symbols(ctx.symbols.clone());
    inner.new_members = Some(declarations);
    parse_domain(&mut inner, node)
}

/// Parse a declared domain and make its members visible to later expressions.
pub(super) fn declared_domain(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut declarations = Vec::new();
    let domain = domain_definition(ctx, node, &mut declarations)?;
    if domain.is_some() {
        ctx.declare_members(declarations);
    }
    Ok(domain)
}

/// Parse an Essence variable domain into its Conjure AST representation.
pub fn parse_domain(
    ctx: &mut ParseContext,
    domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    if super::modules::handles(ctx, domain) {
        return super::modules::domain(ctx, domain);
    }
    match domain.kind() {
        "domain" | "annotation_domain" | "membership_domain" | "atom" => {
            let inner = match domain.child(0) {
                Some(node) => node,
                None => {
                    ctx.record_error(RecoverableParseError::new(
                        format!("{} in expression of kind '{}'", "domain", domain.kind()),
                        Some(domain.range()),
                    ));
                    return Ok(None);
                }
            };
            parse_domain(ctx, inner)
        }
        "enum_domain" | "apply_expr" => {
            if let Some(name) = domain.child_by_field_name("function")
                && let Some(def) = ctx.definition(name)
            {
                let Some(Argument::Domain(d)) = def.apply(ctx, domain, true)? else {
                    return Ok(None);
                };
                return Ok(Some(d));
            }
            parse_enum_domain(ctx, domain)
        }
        "bool_domain" => {
            ctx.add_span_and_doc_hover(&domain, "L_bool", SymbolKind::Domain, None, None);
            Ok(Some(Domain::bool()))
        }
        "int_domain" | "annotation_int_domain" => parse_int_domain(ctx, domain),
        "identifier" => {
            if let Some(def) = ctx.definition(domain) {
                ctx.record_error(def.requires_arguments(domain));
                return Ok(None);
            }
            let Some(decl) = get_declaration_ptr_from_identifier(ctx, domain)? else {
                return Ok(None);
            };
            let is_unnamed = decl.as_unnamed_type().is_some();
            let type_domain = if is_unnamed {
                decl.domain()
            } else {
                decl.as_enumerated_type()
                    .filter(|ty| !ty.is_empty())
                    .map(|ty| ty.to_domain())
            };
            let Some(dom) = type_domain.or_else(|| Domain::reference(decl)) else {
                ctx.record_error(crate::errors::RecoverableParseError::new(
                    format!(
                        "The identifier '{}' is not a valid domain",
                        &ctx.source_code[domain.start_byte()..domain.end_byte()]
                    ),
                    Some(domain.range()),
                ));
                return Ok(None);
            };
            let name = &ctx.source_code[domain.start_byte()..domain.end_byte()];

            // Not form docs, because we need context specific hover info
            span_with_hover(
                &domain,
                ctx.source_code,
                ctx.source_map,
                HoverInfo {
                    description: format!("Domain reference: {name}"),
                    doc_key: None,
                    kind: Some(SymbolKind::Variable),
                    ty: None,
                    decl_span: None, // could link to the declaration span if we wanted
                },
            );
            Ok(Some(dom))
        }
        "tuple" | "tuple_domain" | "annotation_tuple_domain" => parse_tuple_domain(ctx, domain),
        "matrix_domain" | "annotation_matrix_domain" => parse_matrix_domain(ctx, domain),
        "record_domain" | "annotation_record_domain" => parse_named_domain(ctx, domain, false),
        "variant_domain" | "annotation_variant_domain" => parse_named_domain(ctx, domain, true),
        "set_domain" | "annotation_set_domain" => parse_set_domain(ctx, domain),
        "mset_domain" | "annotation_mset_domain" => parse_mset_domain(ctx, domain),
        "sequence_domain" | "annotation_sequence_domain" => parse_sequence_domain(ctx, domain),
        "function_domain" | "annotation_function_domain" => parse_function_domain(ctx, domain),
        "relation_domain" => parse_relation_domain(ctx, domain),
        "partition_domain" => parse_partition_domain(ctx, domain),
        "permutation_domain" => parse_permutation_domain(ctx, domain),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("{} is not a supported domain type", domain.kind()),
                Some(domain.range()),
            ));
            Ok(None)
        }
    }
}

fn parse_mset_domain(
    ctx: &mut ParseContext,
    mset_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut representation = None;
    let mut size = Range::Unbounded;
    let mut occurrence = Range::Unbounded;
    let mut min_size = None;
    let mut max_size = None;
    let mut min_occurrence = None;
    let mut max_occurrence = None;
    let mut value_domain = None;

    for child in named_children(&mset_domain) {
        match child.kind() {
            "identifier" => {}
            "mset_attributes" => {
                for attribute in named_children(&child) {
                    let Some(value_node) = attribute.child_by_field_name("value") else {
                        return Ok(None);
                    };
                    let name = attribute
                        .child_by_field_name("attribute")
                        .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                        .unwrap_or_default();
                    if name == "representation" {
                        representation = Some(
                            ctx.source_code[value_node.start_byte()..value_node.end_byte()]
                                .to_string(),
                        );
                        continue;
                    }
                    // Attribute values may be expressions over givens, e.g. `maxSize |nums|`,
                    // which only become ground once the parameters are instantiated.
                    let Some(value) = parse_int_val(ctx, value_node)? else {
                        return Ok(None);
                    };
                    match name {
                        "size" => size = Range::Single(value),
                        "minSize" => min_size = Some(value),
                        "maxSize" => max_size = Some(value),
                        "minOccur" => min_occurrence = Some(value),
                        "maxOccur" => max_occurrence = Some(value),
                        _ => return Ok(None),
                    }
                }
            }
            "domain" | "annotation_domain" => value_domain = parse_domain(ctx, child)?,
            _ => {}
        }
    }

    if !matches!(size, Range::Single(_)) {
        size = match (min_size, max_size) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }
    occurrence = match (min_occurrence, max_occurrence) {
        (Some(min), Some(max)) => Range::Bounded(min, max),
        (Some(min), None) => Range::UnboundedR(min),
        (None, Some(max)) => Range::UnboundedL(max),
        (None, None) => occurrence,
    };

    let Some(value_domain) = value_domain else {
        ctx.record_error(RecoverableParseError::new(
            "Multiset domain must have a value domain".to_string(),
            Some(mset_domain.range()),
        ));
        return Ok(None);
    };
    let mut attrs = MSetAttr::new(size, occurrence);
    if let Some(representation) = representation {
        attrs = attrs.with_representation(representation);
    }
    Ok(Some(Domain::mset(attrs, value_domain)))
}

fn get_declaration_ptr_from_identifier(
    ctx: &mut ParseContext,
    identifier: Node,
) -> Result<Option<DeclarationPtr>, FatalParseError> {
    let name = Name::user(&ctx.source_code[identifier.start_byte()..identifier.end_byte()]);
    let decl = ctx.declaration(identifier);
    if decl.is_none() {
        ctx.record_error(RecoverableParseError::new(
            format!("The identifier '{}' is not defined", name),
            Some(identifier.range()),
        ));
    }
    Ok(decl)
}

/// The representation named by a domain's `representation` attribute node, as in
/// `int(representation order, 1..4)` or `matrix (representation components) indexed by ...`.
fn representation_field(ctx: &ParseContext, domain: Node) -> Option<String> {
    let value = domain
        .child_by_field_name("representation")?
        .child_by_field_name("value")?;
    Some(ctx.source_code[value.start_byte()..value.end_byte()].to_string())
}

/// The value of an attribute node in an attribute list, e.g. `packed` in `representation packed`.
fn attribute_value_text(ctx: &ParseContext, attribute: Node) -> Option<String> {
    let value = attribute.child_by_field_name("value")?;
    Some(ctx.source_code[value.start_byte()..value.end_byte()].to_string())
}

/// Apply the preference written on a domain, if any, to the domain just built from it.
fn with_representation(domain: DomainPtr, representation: Option<String>) -> DomainPtr {
    match representation {
        Some(representation) => domain.with_representation_preference(&representation),
        None => domain,
    }
}

/// Parse an integer domain. Can be a single integer or a range, optionally preceded by a
/// representation preference: `int(representation order, 1..4)`.
fn parse_int_domain(
    ctx: &mut ParseContext,
    int_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let representation = representation_field(ctx, int_domain);
    let Some(domain) = parse_int_domain_ranges(ctx, int_domain)? else {
        return Ok(None);
    };
    Ok(Some(match representation {
        Some(representation) => domain.with_representation_preference(&representation),
        None => domain,
    }))
}

/// Bare `int` is unbounded. An empty list of ranges denotes the empty domain.
fn parse_int_domain_ranges(
    ctx: &mut ParseContext,
    int_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let int_keyword_node = child!(int_domain, 0, "int");

    let Some(range_list) = int_domain.child_by_field_name("ranges") else {
        ctx.add_span_and_doc_hover(&int_keyword_node, "L_int", SymbolKind::Domain, None, None);
        let int_text = ctx.source_code[int_domain.start_byte()..int_domain.end_byte()].trim();
        return if int_text == "int" {
            Ok(Some(Domain::int_ground(vec![Range::Unbounded])))
        } else {
            Ok(Some(Domain::int_ground(vec![])))
        };
    };
    // `int(<collection>)` takes its values from the collection rather than listing ranges, as in
    // `int([i | i <- nums])`. One component that is collection-valued means this form.
    let components: Vec<_> = named_children(&range_list).collect();
    if let [only] = components.as_slice()
        && matches!(only.kind(), "atom" | "arithmetic_expr")
        && let Some(expr) = parse_collection_valued_expression(ctx, *only)?
    {
        ctx.add_span_and_doc_hover(&int_keyword_node, "int", SymbolKind::Domain, None, None);
        return Ok(Some(Domain::int_from_values(expr)));
    }

    let mut ranges_unresolved: Vec<Range<IntVal>> = Vec::new();
    let mut all_resolved = true;

    for domain_component in named_children(&range_list) {
        match domain_component.kind() {
            "atom" | "arithmetic_expr" | "integer" | "identifier" => {
                let Some(int_val) = parse_int_val(ctx, domain_component)? else {
                    return Ok(None);
                };

                if !matches!(int_val, IntVal::Const(_)) {
                    all_resolved = false;
                }
                ranges_unresolved.push(Range::Single(int_val));
            }
            "int_range" => {
                let lower_bound = match domain_component.child_by_field_name("lower") {
                    Some(node) => {
                        match parse_int_val(ctx, node)? {
                            Some(val) => Some(val),
                            None => return Ok(None), // semantic error occurred
                        }
                    }
                    None => None,
                };
                let upper_bound = match domain_component.child_by_field_name("upper") {
                    Some(node) => {
                        match parse_int_val(ctx, node)? {
                            Some(val) => Some(val),
                            None => return Ok(None), // semantic error occurred
                        }
                    }
                    None => None,
                };

                match (lower_bound, upper_bound) {
                    (Some(lower), Some(upper)) => {
                        if !matches!((&lower, &upper), (IntVal::Const(_), IntVal::Const(_))) {
                            all_resolved = false;
                        }
                        ranges_unresolved.push(Range::Bounded(lower, upper));
                    }
                    (Some(lower), None) => {
                        if !matches!(lower, IntVal::Const(_)) {
                            all_resolved = false;
                        }
                        ranges_unresolved.push(Range::UnboundedR(lower));
                    }
                    (None, Some(upper)) => {
                        if !matches!(upper, IntVal::Const(_)) {
                            all_resolved = false;
                        }
                        ranges_unresolved.push(Range::UnboundedL(upper));
                    }
                    (None, None) => ranges_unresolved.push(Range::Unbounded),
                }
            }
            _ => {
                ctx.record_error(RecoverableParseError::new(
                    format!(
                        "Unexpected int domain component: {}",
                        domain_component.kind()
                    ),
                    Some(domain_component.range()),
                ));
                return Ok(None);
            }
        }
    }

    // If all values are resolved constants, convert IntVals to raw integers
    if all_resolved {
        let ranges: Vec<Range<i32>> = ranges_unresolved
            .into_iter()
            .map(|r| r.resolve())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                FatalParseError::internal_error(
                    format!("could not resolve range: {e}"),
                    Some(int_domain.range()),
                )
            })?
            .into_iter()
            .filter(|range| !matches!(range, Range::Bounded(lower, upper) if lower > upper))
            .collect();

        ctx.add_span_and_doc_hover(&int_keyword_node, "L_int", SymbolKind::Domain, None, None);
        Ok(Some(Domain::int(ranges)))
    } else {
        // Otherwise, keep as an expression-based domain

        // Adding int keyword to the source map with hover info from documentation
        ctx.add_span_and_doc_hover(&int_keyword_node, "L_int", SymbolKind::Domain, None, None);
        Ok(Some(Domain::int(ranges_unresolved)))
    }
}

/// Parse a constant, reference or integer expression in a domain.
fn parse_int_val(ctx: &mut ParseContext, node: Node) -> Result<Option<IntVal>, FatalParseError> {
    if matches!(node.kind(), "atom" | "integer") {
        let text = &ctx.source_code[node.start_byte()..node.end_byte()];
        if let Ok(integer) = text.parse::<i32>() {
            return Ok(Some(IntVal::new_const(integer)));
        }
    }

    if node.kind() == "identifier"
        && ctx.pattern_bindings().is_empty()
        && ctx.definition(node).is_none()
    {
        let Some(decl) = get_declaration_ptr_from_identifier(ctx, node)? else {
            // If identifier isn't defined, it's a semantic error.
            return Ok(None);
        };
        return Ok(Some(IntVal::Reference(Reference::new(decl))));
    }

    let saved_context = ctx.typechecking_context;
    let saved_inner_context = ctx.inner_typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Arithmetic;
    ctx.inner_typechecking_context = TypecheckingContext::Arithmetic;
    let expr = parse_expression(ctx, node)?;
    ctx.typechecking_context = saved_context;
    ctx.inner_typechecking_context = saved_inner_context;

    let Some(expr) = expr else {
        return Ok(None);
    };

    let expr = super::comprehension::substitute_patterns(expr, ctx.pattern_bindings());
    if let Expression::Atomic(_, Atom::Reference(reference)) = &expr
        && let Ok(reference_val) = IntVal::new_ref(reference)
    {
        return Ok(Some(reference_val));
    }

    if let Expression::Atomic(_, Atom::Literal(Literal::Int(value))) = expr {
        return Ok(Some(IntVal::new_const(value)));
    }

    // A single int(...) source can specialise to an integer or a
    // collection. Its signature checks the actual type at each call.
    if ctx.template.is_some()
        && expr
            .try_return_type()
            .is_none_or(|t| t == conjure_cp_core::ast::ReturnType::Unknown)
    {
        return Ok(Some(IntVal::Expr(Moo::new(expr))));
    }
    Ok(IntVal::new_expr(Moo::new(expr)).ok())
}

fn parse_tuple_domain(
    ctx: &mut ParseContext,
    tuple_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut domains: Vec<DomainPtr> = Vec::new();
    let representation = representation_field(ctx, tuple_domain);
    for domain in named_children(&tuple_domain) {
        if domain.kind() == "representation_attribute" {
            continue;
        }
        let Some(parsed_domain) = parse_domain(ctx, domain)? else {
            return Ok(None);
        };
        domains.push(parsed_domain);
    }

    // extract the first child node which should be the 'tuple' keyword for hover info
    if let Some(first) = tuple_domain.child(0)
        && first.kind() == "tuple"
    {
        // Adding tuple to the source map with hover info from documentation
        ctx.add_span_and_doc_hover(&first, "L_tuple", SymbolKind::Domain, None, None);
    }

    Ok(Some(with_representation(
        Domain::tuple(domains),
        representation,
    )))
}

fn parse_matrix_domain(
    ctx: &mut ParseContext,
    matrix_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut domains: Vec<DomainPtr> = Vec::new();
    let representation = representation_field(ctx, matrix_domain);
    let Some(value_domain_node) = field!(recover, ctx, matrix_domain, "value_domain") else {
        return Ok(None);
    };
    let Some(index_domain_list) = field!(recover, ctx, matrix_domain, "index_domain_list") else {
        return Ok(None);
    };
    // The annotation grammar places every index directly on the matrix
    // node. Ordinary domains group them under an index_domain_list.
    let indices = if matrix_domain.kind() == "annotation_matrix_domain" {
        matrix_domain
    } else {
        index_domain_list
    };
    for domain in named_children(&indices)
        .filter(|n| matches!(n.kind(), "domain" | "annotation_domain") && *n != value_domain_node)
    {
        let Some(parsed_domain) = parse_domain(ctx, domain)? else {
            return Ok(None);
        };
        if let Some(req) = &mut ctx.template {
            req.index(&Argument::Domain(parsed_domain.clone()));
        }
        if let Some(name) = parsed_domain.decision_dependency() {
            ctx.record_error(RecoverableParseError::new(
                format!("Category error in matrix index domain `{parsed_domain}`: `{name}` has category decision. The index domain must be known at instantiation time."),
                Some(domain.range()),
            ));
        }
        domains.push(parsed_domain);
    }
    let Some(value_domain) = parse_domain(ctx, value_domain_node)? else {
        return Ok(None);
    };

    // Adding matrix to the source map with hover info from documentation
    let matrix_keyword_node = child!(matrix_domain, 0, "matrix");
    ctx.add_span_and_doc_hover(
        &matrix_keyword_node,
        "matrix",
        SymbolKind::Domain,
        None,
        None,
    );
    Ok(Some(with_representation(
        Domain::matrix(value_domain, domains),
        representation,
    )))
}

fn parse_named_domain(
    ctx: &mut ParseContext,
    node: Node,
    variant: bool,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut entries = Vec::<Field<DomainPtr>>::new();
    let mut sites = std::collections::BTreeMap::new();
    for entry in named_children(&node) {
        if entry.is_extra() || entry.kind() == "representation_attribute" {
            continue;
        }
        let Some(ident) = field!(recover, ctx, entry, "name") else {
            return Ok(None);
        };
        let spelling = &ctx.source_code[ident.byte_range()];
        let name = Name::user(spelling);
        if is_keyword_identifier(spelling) || (variant && is_builtin_operator(spelling)) {
            ctx.record_error(RecoverableParseError::new(
                format!("Cannot use reserved name '{name}' in a domain declaration"),
                Some(ident.range()),
            ));
            continue;
        }
        if sites.contains_key(&name) {
            let kind = if variant {
                "alternative"
            } else {
                "record field"
            };
            ctx.record_error(RecoverableParseError::new(
                format!("Repeated {kind} '{name}'"),
                Some(ident.range()),
            ));
            continue;
        }
        let value = if entry.kind() == "unit_variant" {
            Domain::tuple(Vec::new())
        } else {
            let Some(d) = field!(recover, ctx, entry, "domain") else {
                return Ok(None);
            };
            let Some(value) = parse_domain(ctx, d)? else {
                return Ok(None);
            };
            value
        };
        sites.insert(name.clone(), ident.range());
        entries.push(Field { name, value });
    }
    let domain = if variant {
        let keyword = child!(node, 0, "variant");
        ctx.add_span_and_doc_hover(&keyword, "variant", SymbolKind::Domain, None, None);
        Domain::variant(entries)
    } else {
        let keyword = child!(node, 0, "record");
        ctx.add_span_and_doc_hover(&keyword, "L_record", SymbolKind::Domain, None, None);
        Domain::record(entries)
    };
    if let Some(declarations) = &mut ctx.new_members {
        declarations.push(Declaration {
            owner: domain.return_type(),
            sites,
        });
    }
    Ok(Some(with_representation(
        domain,
        representation_field(ctx, node),
    )))
}

fn parse_sequence_domain(
    ctx: &mut ParseContext,
    sequence_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut size = Range::Unbounded;
    let mut min_size = None;
    let mut max_size = None;
    let mut jectivity = JectivityAttr::None;
    let mut representation = None;
    let mut value_domain: Option<DomainPtr> = None;

    for child in named_children(&sequence_domain) {
        match child.kind() {
            "sequence_attributes" => {
                for attribute in named_children(&child) {
                    let name = attribute
                        .child_by_field_name("attribute")
                        .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                        .unwrap_or_default();
                    match name {
                        "size" | "minSize" | "maxSize" => {
                            let Some(value_node) = attribute.child_by_field_name("value") else {
                                return Ok(None);
                            };
                            // Attribute values may be expressions over givens, e.g.
                            // `maxSize n`, which only become ground once the parameters are
                            // instantiated.
                            let Some(value) = parse_int_val(ctx, value_node)? else {
                                return Ok(None);
                            };
                            match name {
                                "size" => size = Range::Single(value),
                                "minSize" => min_size = Some(value),
                                "maxSize" => max_size = Some(value),
                                _ => conjure_cp_core::bug!(
                                    "unexpected sequence size attribute {name}"
                                ),
                            }
                        }
                        "injective" => jectivity = JectivityAttr::Injective,
                        "surjective" => jectivity = JectivityAttr::Surjective,
                        "bijective" => jectivity = JectivityAttr::Bijective,
                        "representation" => representation = attribute_value_text(ctx, attribute),
                        _ => return Ok(None),
                    }
                }
            }
            "domain" | "annotation_domain" => value_domain = parse_domain(ctx, child)?,
            _ => {}
        }
    }

    if !matches!(size, Range::Single(_)) {
        size = match (min_size, max_size) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }

    let Some(value_domain) = value_domain else {
        ctx.record_error(RecoverableParseError::new(
            "Sequence domain must have a value domain".to_string(),
            Some(sequence_domain.range()),
        ));
        return Ok(None);
    };

    // Adding sequence keyword to the source map with hover info from documentation
    let sequence_keyword_node = child!(sequence_domain, 0, "sequence");
    ctx.add_span_and_doc_hover(
        &sequence_keyword_node,
        "sequence",
        SymbolKind::Domain,
        None,
        None,
    );

    let attrs = SequenceAttr {
        size,
        jectivity,
        representation,
    };
    Ok(Some(Domain::sequence(attrs, value_domain)))
}

// e.g. function int(1..3) --> int(1..3), function (total) bool --> int(13,17),
// function (minSize 1) int(1..2) --> set (size 1) of int(1..2). Mirrors
// parse_sequence_domain, plus the extra `partiality` field FuncAttr has.
fn parse_function_domain(
    ctx: &mut ParseContext,
    function_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut size = Range::Unbounded;
    let mut min_size = None;
    let mut max_size = None;
    let mut partiality = PartialityAttr::Partial;
    let mut jectivity = JectivityAttr::None;
    let mut representation = None;

    for child in named_children(&function_domain) {
        if child.kind() == "function_attributes" {
            for attribute in named_children(&child) {
                let name = attribute
                    .child_by_field_name("attribute")
                    .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                    .unwrap_or_default();
                match name {
                    "size" | "minSize" | "maxSize" => {
                        let Some(value_node) = attribute.child_by_field_name("value") else {
                            return Ok(None);
                        };
                        let Some(value) = parse_int_val(ctx, value_node)? else {
                            return Ok(None);
                        };
                        match name {
                            "size" => size = Range::Single(value),
                            "minSize" => min_size = Some(value),
                            "maxSize" => max_size = Some(value),
                            _ => conjure_cp_core::bug!("unexpected function size attribute {name}"),
                        }
                    }
                    "total" => partiality = PartialityAttr::Total,
                    "injective" => jectivity = JectivityAttr::Injective,
                    "surjective" => jectivity = JectivityAttr::Surjective,
                    "bijective" => jectivity = JectivityAttr::Bijective,
                    "representation" => representation = attribute_value_text(ctx, attribute),
                    _ => return Ok(None),
                }
            }
        }
    }

    if !matches!(size, Range::Single(_)) {
        size = match (min_size, max_size) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }

    let Some(domain_from_node) = function_domain.child_by_field_name("domain_from") else {
        ctx.record_error(RecoverableParseError::new(
            "Function domain must have a domain".to_string(),
            Some(function_domain.range()),
        ));
        return Ok(None);
    };
    let Some(domain_from) = parse_domain(ctx, domain_from_node)? else {
        return Ok(None);
    };

    let Some(domain_to_node) = function_domain.child_by_field_name("domain_to") else {
        ctx.record_error(RecoverableParseError::new(
            "Function domain must have a codomain".to_string(),
            Some(function_domain.range()),
        ));
        return Ok(None);
    };
    let Some(domain_to) = parse_domain(ctx, domain_to_node)? else {
        return Ok(None);
    };

    // Adding function keyword to the source map with hover info from documentation
    let function_keyword_node = child!(function_domain, 0, "function");
    ctx.add_span_and_doc_hover(
        &function_keyword_node,
        "function",
        SymbolKind::Domain,
        None,
        None,
    );

    let attrs = FuncAttr {
        size,
        partiality,
        jectivity,
        representation,
    };
    Ok(Some(Domain::function(attrs, domain_from, domain_to)))
}

// e.g. relation of (int(1..3) * bool), relation (size 2, irreflexive) of (int(0..5) * int(0..5)).
// Binary relation attributes only make sense for a binary relation whose two columns share a
// domain; that constraint is enforced by the representations (`init`), not the parser.
fn parse_relation_domain(
    ctx: &mut ParseContext,
    relation_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut size = Range::Unbounded;
    let mut min_size = None;
    let mut max_size = None;
    let mut binary = Vec::new();
    let mut representation = None;

    for child in named_children(&relation_domain) {
        if child.kind() == "relation_attributes" {
            for attribute in named_children(&child) {
                let name = attribute
                    .child_by_field_name("attribute")
                    .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                    .unwrap_or_default();
                match name {
                    "size" | "minSize" | "maxSize" => {
                        let Some(value_node) = attribute.child_by_field_name("value") else {
                            return Ok(None);
                        };
                        let Some(value) = parse_int_val(ctx, value_node)? else {
                            return Ok(None);
                        };
                        match name {
                            "size" => size = Range::Single(value),
                            "minSize" => min_size = Some(value),
                            "maxSize" => max_size = Some(value),
                            _ => conjure_cp_core::bug!("unexpected relation size attribute {name}"),
                        }
                    }
                    "representation" => representation = attribute_value_text(ctx, attribute),
                    _ => {
                        let Some(bin_attr) = BinaryAttr::from_keyword(name) else {
                            return Ok(None);
                        };
                        binary.push(bin_attr);
                    }
                }
            }
        }
    }

    if !matches!(size, Range::Single(_)) {
        size = match (min_size, max_size) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }

    let Some(column_list) = field!(recover, ctx, relation_domain, "relation_domain_list") else {
        return Ok(None);
    };
    let mut columns: Vec<DomainPtr> = Vec::new();
    for column in named_children(&column_list) {
        let Some(parsed) = parse_domain(ctx, column)? else {
            return Ok(None);
        };
        columns.push(parsed);
    }

    // Adding relation keyword to the source map with hover info from documentation
    let relation_keyword_node = child!(relation_domain, 0, "relation");
    ctx.add_span_and_doc_hover(
        &relation_keyword_node,
        "relation",
        SymbolKind::Domain,
        None,
        None,
    );

    let attrs = RelAttr {
        size,
        binary,
        representation,
    };
    Ok(Some(Domain::relation(attrs, columns)))
}

fn parse_partition_domain(
    ctx: &mut ParseContext,
    partition_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut num_parts = Range::Unbounded;
    let mut min_num_parts = None;
    let mut max_num_parts = None;
    let mut part_len = Range::Unbounded;
    let mut min_part_len = None;
    let mut max_part_len = None;
    let mut is_regular = false;
    let mut representation = None;

    for child in named_children(&partition_domain) {
        if child.kind() == "partition_attributes" {
            for attribute in named_children(&child) {
                let name = attribute
                    .child_by_field_name("attribute")
                    .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                    .unwrap_or_default();
                match name {
                    "numParts" | "minNumParts" | "maxNumParts" | "partSize" | "minPartSize"
                    | "maxPartSize" => {
                        let Some(value_node) = attribute.child_by_field_name("value") else {
                            return Ok(None);
                        };
                        let Some(value) = parse_int_val(ctx, value_node)? else {
                            return Ok(None);
                        };
                        match name {
                            "numParts" => num_parts = Range::Single(value),
                            "minNumParts" => min_num_parts = Some(value),
                            "maxNumParts" => max_num_parts = Some(value),
                            "partSize" => part_len = Range::Single(value),
                            "minPartSize" => min_part_len = Some(value),
                            "maxPartSize" => max_part_len = Some(value),
                            _ => {
                                conjure_cp_core::bug!("unexpected partition size attribute {name}")
                            }
                        }
                    }
                    "regular" => is_regular = true,
                    "representation" => representation = attribute_value_text(ctx, attribute),
                    _ => return Ok(None),
                }
            }
        }
    }

    if !matches!(num_parts, Range::Single(_)) {
        num_parts = match (min_num_parts, max_num_parts) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }
    if !matches!(part_len, Range::Single(_)) {
        part_len = match (min_part_len, max_part_len) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }

    let Some(value_domain) = field!(recover, ctx, partition_domain, "value_domain") else {
        return Ok(None);
    };
    let Some(inner) = parse_domain(ctx, value_domain)? else {
        return Ok(None);
    };

    let partition_keyword_node = child!(partition_domain, 0, "partition");
    ctx.add_span_and_doc_hover(
        &partition_keyword_node,
        "partition",
        SymbolKind::Domain,
        None,
        None,
    );

    let attrs = PartitionAttr {
        num_parts,
        part_len,
        is_regular,
        representation,
    };
    Ok(Some(Domain::partition(attrs, inner)))
}

fn parse_permutation_domain(
    ctx: &mut ParseContext,
    permutation_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut num_moved = Range::Unbounded;
    let mut min_num_moved = None;
    let mut max_num_moved = None;
    let mut representation = None;

    for child in named_children(&permutation_domain) {
        if child.kind() == "permutation_attributes" {
            for attribute in named_children(&child) {
                let name = attribute
                    .child_by_field_name("attribute")
                    .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                    .unwrap_or_default();
                if name == "representation" {
                    representation = attribute_value_text(ctx, attribute);
                    continue;
                }
                let Some(value_node) = attribute.child_by_field_name("value") else {
                    return Ok(None);
                };
                let Some(value) = parse_int_val(ctx, value_node)? else {
                    return Ok(None);
                };
                match name {
                    "numMoved" => num_moved = Range::Single(value),
                    "minNumMoved" => min_num_moved = Some(value),
                    "maxNumMoved" => max_num_moved = Some(value),
                    _ => return Ok(None),
                }
            }
        }
    }

    if !matches!(num_moved, Range::Single(_)) {
        num_moved = match (min_num_moved, max_num_moved) {
            (Some(min), Some(max)) => Range::Bounded(min, max),
            (Some(min), None) => Range::UnboundedR(min),
            (None, Some(max)) => Range::UnboundedL(max),
            (None, None) => Range::Unbounded,
        };
    }

    let Some(value_domain) = field!(recover, ctx, permutation_domain, "value_domain") else {
        return Ok(None);
    };
    let Some(inner) = parse_domain(ctx, value_domain)? else {
        return Ok(None);
    };

    let permutation_keyword_node = child!(permutation_domain, 0, "permutation");
    ctx.add_span_and_doc_hover(
        &permutation_keyword_node,
        "permutation",
        SymbolKind::Domain,
        None,
        None,
    );

    let attrs = PermutationAttr {
        num_moved,
        representation,
    };
    Ok(Some(Domain::permutation(attrs, inner)))
}

pub fn parse_set_domain(
    ctx: &mut ParseContext,
    set_domain: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let mut size = Range::Unbounded;
    let mut min_size = None;
    let mut max_size = None;
    let mut representation = None;
    let mut value_domain: Option<DomainPtr> = None;

    for child in named_children(&set_domain) {
        match child.kind() {
            "set_attributes" => {
                for attribute in named_children(&child) {
                    let Some(value_node) = attribute.child_by_field_name("value") else {
                        return Ok(None);
                    };
                    let name = attribute
                        .child_by_field_name("attribute")
                        .map(|node| &ctx.source_code[node.start_byte()..node.end_byte()])
                        .unwrap_or_default();
                    if name == "representation" {
                        representation = Some(
                            ctx.source_code[value_node.start_byte()..value_node.end_byte()]
                                .to_string(),
                        );
                        continue;
                    }
                    // Attribute values may be expressions over givens, e.g. `maxSize |nums|`,
                    // which only become ground once the parameters are instantiated.
                    let Some(value) = parse_int_val(ctx, value_node)? else {
                        return Ok(None);
                    };
                    match name {
                        "size" => size = Range::Single(value),
                        "minSize" => min_size = Some(value),
                        "maxSize" => max_size = Some(value),
                        _ => return Ok(None),
                    }
                }
            }
            "domain" | "annotation_domain" => {
                let Some(parsed_domain) = parse_domain(ctx, child)? else {
                    return Ok(None);
                };
                value_domain = Some(parsed_domain);
            }
            _ => {
                ctx.record_error(RecoverableParseError::new(
                    format!("Unrecognized set domain child kind: {}", child.kind()),
                    Some(child.range()),
                ));
                return Ok(None);
            }
        }
    }

    if let Some(domain) = value_domain {
        // Adding set to the source map with hover info from documentation
        let set_keyword_node = child!(set_domain, 0, "set");
        // No documentation available for set domain, using fallback description
        ctx.add_span_and_doc_hover(&set_keyword_node, "set", SymbolKind::Domain, None, None);
        if !matches!(size, Range::Single(_)) {
            size = match (min_size, max_size) {
                (Some(min), Some(max)) => Range::Bounded(min, max),
                (Some(min), None) => Range::UnboundedR(min),
                (None, Some(max)) => Range::UnboundedL(max),
                (None, None) => Range::Unbounded,
            };
        }
        let mut attr = SetAttr::new(size);
        if let Some(repr) = representation {
            attr = attr.with_representation(repr);
        }
        Ok(Some(Domain::set(attr, domain)))
    } else {
        ctx.record_error(RecoverableParseError::new(
            "Set domain must have a value domain".to_string(),
            Some(set_domain.range()),
        ));
        Ok(None)
    }
}

/// Parses `node` when it denotes a collection of integers, for `int(<collection>)`.
///
/// Returns `None` without recording an error when it is something else, so the caller can carry on
/// reading the node as an ordinary range bound.
fn parse_collection_valued_expression(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<Expression>, FatalParseError> {
    let saved_context = ctx.typechecking_context;
    let saved_inner_context = ctx.inner_typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let parsed = parse_expression(ctx, node);
    ctx.typechecking_context = saved_context;
    ctx.inner_typechecking_context = saved_inner_context;

    let Some(expr) = parsed? else {
        return Ok(None);
    };
    use conjure_cp_core::ast::ReturnType;
    let Some(element) = expr.return_type().elem_type() else {
        return Ok(None);
    };
    if !matches!(element, ReturnType::Int | ReturnType::Unknown) {
        ctx.record_error(RecoverableParseError::new(
            "Expected a collection of integers in int(...)".to_owned(),
            Some(node.range()),
        ));
    }
    Ok(Some(expr))
}

fn parse_enum_domain(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let Some(name) = field!(recover, ctx, node, "function") else {
        return Ok(None);
    };
    let Some(declaration) = get_declaration_ptr_from_identifier(ctx, name)? else {
        return Ok(None);
    };
    let Some(ty) = declaration.as_enumerated_type().map(|ty| ty.clone()) else {
        ctx.record_error(RecoverableParseError::new(
            "Expected an enumerated type".to_owned(),
            Some(name.range()),
        ));
        return Ok(None);
    };
    let entries: Vec<_> = node
        .children_by_field_name("argument", &mut node.walk())
        .collect();
    if entries.is_empty() || entries.iter().any(|n| n.kind() == "named_argument") {
        ctx.record_error(RecoverableParseError::new(
            "Expected one or more enumerated values or ranges".to_owned(),
            Some(node.range()),
        ));
        return Ok(None);
    }
    let mut ranges = Vec::new();
    for range in entries {
        let mut parse_bound = |bound| -> Result<Option<EnumVariantVal>, FatalParseError> {
            let saved = ctx.typechecking_context;
            ctx.typechecking_context = TypecheckingContext::Unknown;
            let result = parse_expression(ctx, bound);
            ctx.typechecking_context = saved;
            let Some(expression) = result? else {
                return Ok(None);
            };
            if let Expression::Atomic(_, Atom::Reference(reference)) = expression
                && reference.ptr().return_type()
                    == conjure_cp_core::ast::ReturnType::EnumeratedType(ty.clone())
            {
                return Ok(Some(EnumVariantVal(reference)));
            }
            ctx.record_error(RecoverableParseError::new(
                "Expected a member of this enumerated type".to_owned(),
                Some(bound.range()),
            ));
            Ok(None)
        };
        if range.kind() == "int_range" {
            let lower = match range.child_by_field_name("lower") {
                Some(bound) => {
                    let Some(value) = parse_bound(bound)? else {
                        return Ok(None);
                    };
                    Some(value)
                }
                None => None,
            };
            let upper = match range.child_by_field_name("upper") {
                Some(bound) => {
                    let Some(value) = parse_bound(bound)? else {
                        return Ok(None);
                    };
                    Some(value)
                }
                None => None,
            };
            ranges.push(match (lower, upper) {
                (Some(a), Some(b)) => Range::Bounded(a, b),
                (Some(a), None) => Range::UnboundedR(a),
                (None, Some(b)) => Range::UnboundedL(b),
                (None, None) => Range::Unbounded,
            });
        } else {
            let Some(value) = parse_bound(range)? else {
                return Ok(None);
            };
            ranges.push(Range::Single(value));
        }
    }
    Ok(Some(Domain::enumerated(ty, ranges)))
}
