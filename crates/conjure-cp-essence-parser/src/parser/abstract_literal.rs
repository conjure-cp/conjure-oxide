use crate::errors::{FatalParseError, RecoverableParseError};
use crate::expression::parse_expression;
use crate::field;
use crate::parser::ParseContext;
use crate::parser::domain::parse_domain;
use crate::util::{TypecheckingContext, named_children};
use conjure_cp_core::ast::{
    AbstractLiteral, Domain, DomainPtr, Expression, Field, Metadata, Moo, Name,
};
use conjure_cp_core::{domain_int, range};
use tree_sitter::Node;

/// These literals and their domains have identical syntax. A call taking
/// a value selects the literal, whereas a domain parameter selects the domain.
pub(super) fn ambiguous_literal(node: Node) -> Option<Node> {
    if node.kind() != "membership_domain" {
        return None;
    }
    let domain = node.named_child(0)?;
    match domain.kind() {
        "tuple_domain" | "record_domain" if domain.named_child_count() == 0 => Some(domain),
        "variant_domain"
            if domain.named_child_count() == 1
                && domain.named_child(0)?.kind() == "unit_variant" =>
        {
            Some(domain)
        }
        _ => None,
    }
}

/// Interpret an ambiguous application argument as a value literal.
pub(super) fn parse_argument_literal(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<Expression>, FatalParseError> {
    let literal = match ambiguous_literal(node) {
        Some(d) if d.kind() == "tuple_domain" => AbstractLiteral::Tuple(Vec::new()),
        Some(d) if d.kind() == "record_domain" => AbstractLiteral::Record(Vec::new()),
        Some(d) => {
            let Some(value) = parse_variant(ctx, &d)? else {
                return Ok(None);
            };
            value
        }
        None => {
            ctx.record_error(RecoverableParseError::new(
                "Expected a value argument, got a domain".to_owned(),
                Some(node.range()),
            ));
            return Ok(None);
        }
    };
    Ok(ctx.literal(ambiguous_literal(node).unwrap_or(node), literal))
}

/// Parse a literal and check any element types already known at this point.
pub fn parse_abstract(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    if typecheck_abstract_literal(ctx, node, node.kind()) {
        return Ok(None);
    }

    let literal = match node.kind() {
        "record" => parse_record(ctx, node),
        "variant" => parse_variant(ctx, node),
        "tuple" => parse_tuple(ctx, node),
        "matrix" => parse_matrix(ctx, node),
        "set_literal" => parse_set_literal(ctx, node),
        "mset_literal" => parse_mset_literal(ctx, node),
        "sequence_literal" => parse_sequence_literal(ctx, node),
        "function_literal" => parse_function_literal(ctx, node),
        "relation_literal" => parse_relation_literal(ctx, node),
        "partition_literal" => parse_partition_literal(ctx, node),
        "permutation_literal" => parse_permutation_literal(ctx, node),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected abstract literal, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }?;
    if let Some(value) = &literal
        && let Err(message) = check_literal(value)
    {
        ctx.record_error(RecoverableParseError::new(message, Some(node.range())));
        return Ok(None);
    }
    Ok(literal)
}

/// Infer a single type from the known entries, leaving parameters for instantiation.
fn check_entries<'a>(entries: impl Iterator<Item = &'a Expression>) -> Result<(), String> {
    use conjure_cp_core::ast::ReturnType;
    let mut common = ReturnType::Unknown;
    for ty in entries.filter_map(Expression::try_return_type) {
        common = super::atom::common_type(&common, &ty)
            .ok_or_else(|| format!("Incompatible literal elements of types {common} and {ty}"))?;
    }
    Ok(())
}

/// Tuple positions are independent. Relation columns, function keys and
/// function values each have a common type.
fn check_literal(literal: &AbstractLiteral<Expression>) -> Result<(), String> {
    use AbstractLiteral::{
        Function, MSet, Matrix, Partition, Permutation, Record, Relation, Sequence, Set, Tuple,
        Variant,
    };
    match literal {
        Matrix(entries, axis) => {
            if !axis.depends_on_application()
                && !entries.iter().any(Expression::depends_on_application)
            {
                conjure_cp_core::ast::matrix::validate_literal(axis, entries)
                    .map_err(|e| e.to_string())?;
            }
            check_entries(entries.iter())
        }
        Set(entries) | MSet(entries) | Sequence(entries) => check_entries(entries.iter()),
        Function(pairs) => {
            check_entries(pairs.iter().map(|(k, _)| k))?;
            check_entries(pairs.iter().map(|(_, v)| v))
        }
        Partition(rows) => {
            check_entries(rows.iter().flatten())?;
            if rows
                .iter()
                .flatten()
                .any(Expression::depends_on_application)
            {
                return Ok(());
            }
            conjure_cp_core::ast::eval::validate_partition_literal(rows).map_err(|e| e.to_string())
        }
        Permutation(rows) => check_entries(rows.iter().flatten()),
        Relation(rows) => {
            if let Some(first) = rows.first() {
                if rows.iter().any(|row| row.len() != first.len()) {
                    return Err("Each row of a relation must have the same number of fields".into());
                }
                for i in 0..first.len() {
                    check_entries(rows.iter().map(|row| &row[i]))?;
                }
            }
            Ok(())
        }
        Record(fields) => {
            let mut names = std::collections::BTreeSet::new();
            for field in fields {
                if !names.insert(&field.name) {
                    return Err(format!("Repeated record field `{}`", field.name));
                }
            }
            Ok(())
        }
        Variant(_) | Tuple(_) => Ok(()),
    }
}

pub(super) fn typecheck_abstract_literal(ctx: &mut ParseContext, node: &Node, kind: &str) -> bool {
    let got = match kind {
        "set_literal" => "set",
        "mset_literal" => "mset",
        "sequence_literal" => "sequence",
        "function_literal" => "function",
        "relation_literal" => "relation",
        "partition_literal" => "partition",
        "permutation_literal" => "permutation",
        "matrix" => "matrix",
        "tuple" => "tuple",
        "record" => "record",
        "variant" => "variant",
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected abstract literal, got: {}", node.kind()),
                Some(node.range()),
            ));
            return true;
        }
    };

    if !ctx.typechecking_context.accepts(got) {
        let expected = ctx.typechecking_context.expected();
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: {}\n\tGot: {}",
                ctx.source_code[node.start_byte()..node.end_byte()].trim(),
                expected,
                got
            ),
            Some(node.range()),
        ));
        return true;
    }

    false
}

/// Parse `variant { None }` as `variant { None = tuple() }`.
fn parse_variant(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let Some(pair) = node
        .child_by_field_name("name_value_pair")
        .or_else(|| node.named_child(0))
    else {
        return Ok(None);
    };
    let Some(name_node) = field!(recover, ctx, pair, "name") else {
        return Ok(None);
    };
    let name = Name::user(&ctx.source_code[name_node.byte_range()]);
    let payload = if pair.kind() == "unit_variant" {
        None
    } else {
        let Some(value) = field!(recover, ctx, pair, "value") else {
            return Ok(None);
        };
        Some(value)
    };
    Ok(variant_field(ctx, name, payload)?.map(AbstractLiteral::Variant))
}

/// Both spellings carry the empty tuple for an alternative without a payload.
pub(super) fn variant_field(
    ctx: &mut ParseContext,
    name: Name,
    payload: Option<Node>,
) -> Result<Option<Moo<Field<Expression>>>, FatalParseError> {
    let value = if let Some(value_node) = payload {
        let saved_context = ctx.typechecking_context;
        let saved_inner_context = ctx.inner_typechecking_context;
        ctx.typechecking_context = ctx.inner_typechecking_context;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let value = parse_expression(ctx, value_node)?;
        ctx.typechecking_context = saved_context;
        ctx.inner_typechecking_context = saved_inner_context;
        let Some(value) = value else {
            return Ok(None);
        };
        value
    } else {
        Expression::AbstractLiteral(Metadata::new(), AbstractLiteral::Tuple(Vec::new()))
    };
    Ok(Some(Moo::new(Field { name, value })))
}

fn parse_record(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut values = Vec::new();
    let mut had_error = false;
    for child in node.children_by_field_name("name_value_pair", &mut node.walk()) {
        let Some(name_node) = field!(recover, ctx, child, "name") else {
            return Ok(None);
        };
        let name_str = &ctx.source_code[name_node.start_byte()..name_node.end_byte()];
        let name = conjure_cp_core::ast::Name::user(name_str);

        let Some(value_node) = field!(recover, ctx, child, "value") else {
            return Ok(None);
        };

        // Record fields are heterogeneous, just like tuple positions.
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let Some(value) = parse_expression(ctx, value_node)? else {
            had_error = true;
            continue;
        };

        values.push(conjure_cp_core::ast::records::Field { name, value });
    }

    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Record(values)))
    }
}

fn parse_tuple(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    // Save the typechecking context
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;

    let mut elements = Vec::new();
    let mut had_error = false;
    for child in named_children(node) {
        // A tuple is heterogeneous: each position has its own type, so the surrounding scalar
        // context says nothing about any given element. `(y, z)` of type `(int, bool)` must not
        // have `z` checked against the tuple's own context.
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        let Some(expr) = parse_expression(ctx, child)? else {
            had_error = true;
            continue;
        };
        elements.push(expr);
    }

    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Tuple(elements)))
    }
}

/// Parse a matrix literal and infer its index domain when omitted.
fn parse_matrix(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    // Save the typechecking contexts
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;

    let mut elements = vec![];
    let mut domain: Option<DomainPtr> = None;
    let mut had_error = false;
    for child in named_children(node) {
        if matches!(child.kind(), "single_line_comment" | "language_declaration") {
            continue;
        }
        if child.kind() == "arithmetic_expr"
            || child.kind() == "bool_expr"
            || child.kind() == "comparison_expr"
            || child.kind() == "atom"
        {
            // Parse elements with inner typechecking context
            ctx.typechecking_context = saved_inner_ctx;
            ctx.inner_typechecking_context = TypecheckingContext::Unknown;

            let Some(expr) = parse_expression(ctx, child)? else {
                had_error = true;
                continue;
            };
            elements.push(expr);
        } else {
            // Parse domains with unknown typechecking context
            ctx.typechecking_context = TypecheckingContext::Unknown;

            let Some(parsed_domain) = parse_domain(ctx, child)? else {
                had_error = true;
                continue;
            };
            domain = Some(parsed_domain);
        }
    }
    if domain.is_none() {
        let count = elements.len() as i32;
        domain = Some(if count == 0 {
            Domain::int_ground(vec![])
        } else {
            domain_int!(1..count)
        });
    }

    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Matrix(elements, domain.unwrap())))
    }
}

fn parse_set_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    // Save the typechecking contexts
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;

    let mut elements = Vec::new();
    let mut had_error = false;
    for child in named_children(node) {
        // Parse elements with inner typechecking context
        ctx.typechecking_context = saved_inner_ctx;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        let Some(expr) = parse_expression(ctx, child)? else {
            had_error = true;
            continue;
        };
        elements.push(expr);
    }

    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Set(elements)))
    }
}

fn parse_mset_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut elements = Vec::new();
    let mut had_error = false;
    for child in named_children(node) {
        ctx.typechecking_context = saved_inner_ctx;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let Some(expression) = parse_expression(ctx, child)? else {
            had_error = true;
            continue;
        };
        elements.push(expression);
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::MSet(elements)))
    }
}

fn parse_sequence_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut elements = Vec::new();
    let mut had_error = false;
    for child in named_children(node) {
        ctx.typechecking_context = saved_inner_ctx;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let Some(expression) = parse_expression(ctx, child)? else {
            had_error = true;
            continue;
        };
        elements.push(expression);
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Sequence(elements)))
    }
}

/// Parse a function literal and check its known mappings.
fn parse_function_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut pairs = Vec::new();
    let mut had_error = false;
    for pair in named_children(node) {
        // key/value can be of any type (matching the domain/codomain of the function), so
        // typecheck context is relaxed here, mirroring the other abstract literal parsers.
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        let Some(key_node) = field!(recover, ctx, pair, "key") else {
            had_error = true;
            continue;
        };
        let Some(key) = parse_expression(ctx, key_node)? else {
            had_error = true;
            continue;
        };

        let Some(value_node) = field!(recover, ctx, pair, "value") else {
            had_error = true;
            continue;
        };
        let Some(value) = parse_expression(ctx, value_node)? else {
            had_error = true;
            continue;
        };

        pairs.push((key, value));
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        if !pairs
            .iter()
            .any(|(key, value)| key.depends_on_application() || value.depends_on_application())
            && let Err(error) = conjure_cp_core::ast::eval::validate_function_literal(&pairs)
        {
            ctx.record_error(RecoverableParseError::new(
                error.to_string(),
                Some(node.range()),
            ));
        }
        Ok(Some(AbstractLiteral::Function(pairs)))
    }
}

fn parse_relation_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut tuples = Vec::new();
    let mut had_error = false;
    for tuple_node in named_children(node) {
        let mut fields = Vec::new();
        for field_node in named_children(&tuple_node) {
            // Each column can be of any type (matching the relation's own column domains), so
            // typecheck context is relaxed here, mirroring the other abstract literal parsers.
            ctx.typechecking_context = TypecheckingContext::Unknown;
            ctx.inner_typechecking_context = TypecheckingContext::Unknown;

            let Some(expr) = parse_expression(ctx, field_node)? else {
                had_error = true;
                continue;
            };
            fields.push(expr);
        }
        tuples.push(fields);
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Relation(tuples)))
    }
}

/// Parse a collection of set literals as the parts of a partition.
fn parse_partition_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut parts = Vec::new();
    let mut had_error = false;
    for part_node in named_children(node) {
        // Each part is itself a set literal; its elements can be of any type (matching the
        // partition's own inner domain), so typecheck context is relaxed here, mirroring the
        // other abstract literal parsers.
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        let Some(AbstractLiteral::Set(elements)) = parse_set_literal(ctx, &part_node)? else {
            had_error = true;
            continue;
        };
        parts.push(elements);
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        Ok(Some(AbstractLiteral::Partition(parts)))
    }
}

/// Parse disjoint cycles and report repeated points known at parse time.
fn parse_permutation_literal(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<AbstractLiteral<Expression>>, FatalParseError> {
    let saved_ctx = ctx.typechecking_context;
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut cycles = Vec::new();
    let mut had_error = false;
    for cycle_node in named_children(node) {
        let mut elements = Vec::new();
        for element_node in named_children(&cycle_node) {
            // Each element can be of any type (matching the permutation's own inner domain), so
            // typecheck context is relaxed here, mirroring the other abstract literal parsers.
            ctx.typechecking_context = TypecheckingContext::Unknown;
            ctx.inner_typechecking_context = TypecheckingContext::Unknown;

            let Some(expr) = parse_expression(ctx, element_node)? else {
                had_error = true;
                continue;
            };
            elements.push(expr);
        }
        cycles.push(elements);
    }
    ctx.typechecking_context = saved_ctx;
    ctx.inner_typechecking_context = saved_inner_ctx;
    if had_error {
        Ok(None)
    } else {
        if !cycles
            .iter()
            .flatten()
            .any(Expression::depends_on_application)
            && let Err(error) = conjure_cp_core::ast::eval::validate_permutation_literal(&cycles)
        {
            ctx.record_error(RecoverableParseError::new(
                error.to_string(),
                Some(node.range()),
            ));
        }
        Ok(Some(AbstractLiteral::Permutation(cycles)))
    }
}
