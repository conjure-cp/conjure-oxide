use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::errors::{FatalParseError, RecoverableParseError};
use crate::parser::ParseContext;
use crate::parser::atom::{matrix_operand_type, parse_atom, parse_table_operand, type_accepts};
use crate::parser::comprehension::parse_quantifier_or_aggregate_expr;
use crate::parser::domain::parse_domain;
use crate::parser::global_constraints::{
    ALL_DIFFERENT, ALL_DIFFERENT_EXCEPT, AT_LEAST, AT_MOST, GLOBAL_CARDINALITY,
};
use crate::util::TypecheckingContext;
use crate::{child, field, named_child};
use conjure_cp_core::ast::ac_operators::ACOperatorKind;
use conjure_cp_core::ast::categories::{Category, CategoryOf};
use conjure_cp_core::ast::{
    Atom, DeclarationKind, DomainPtr, Expression, GroundDomain, Literal, Metadata, Moo, Name,
    ReturnType, Typeable,
};
use conjure_cp_core::{domain_int, matrix_expr, range};
use tree_sitter::Node;

/// Parses an expression in the expected type context.
pub fn parse_expression(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<Expression>, FatalParseError> {
    let outer = ctx.typechecking_context;
    let inner = ctx.inner_typechecking_context;
    let result = parse_expression_in_context(ctx, node);
    ctx.typechecking_context = outer;
    ctx.inner_typechecking_context = inner;
    result
}

/// Operand expectations belong to this expression. For instance, a sum in a
/// function key expects a collection, but its image need not be a collection.
fn parse_expression_in_context(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<Expression>, FatalParseError> {
    match node.kind() {
        "atom"
        | "sub_atom_expr"
        | "primary_atom"
        | "constant"
        | "identifier"
        | "metavar"
        | "matrix"
        | "record"
        | "variant"
        | "tuple"
        | "set_literal"
        | "mset_literal"
        | "sequence_literal"
        | "function_literal"
        | "relation_literal"
        | "partition_literal"
        | "permutation_literal"
        | "comprehension"
        | "index_or_slice"
        | "flatten"
        | "catch_undefined_expr"
        | "element_id"
        | "table"
        | "negative_table"
        | "short_table"
        | "enum_operator"
        | "perm_inverse_expr"
        | "compose_expr"
        | "from_solution"
        | "apply_expr"
        | "image_expr"
        | "image_set_expr"
        | "pre_image_expr"
        | "inverse_expr"
        | "restrict_expr"
        | "defined_expr"
        | "range_expr"
        | "to_set_expr"
        | "to_mset_expr"
        | "to_relation_expr"
        | "attribute_as_constraint_expr"
        | "together_expr"
        | "apart_expr"
        | "party_expr"
        | "parts_expr"
        | "participants_expr" => parse_atom(ctx, &node),
        "bool_expr" => {
            if ctx.typechecking_context == TypecheckingContext::Arithmetic {
                ctx.record_error(RecoverableParseError::new(
                    format!(
                        "Type error: {}\n\tExpected: int\n\tGot: boolean expression",
                        &ctx.source_code[node.start_byte()..node.end_byte()]
                    ),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            parse_boolean_expression(ctx, &node)
        }
        "arithmetic_expr" => {
            if ctx.typechecking_context == TypecheckingContext::Boolean {
                ctx.record_error(RecoverableParseError::new(
                    format!(
                        "Type error: {}\n\tExpected: bool\n\tGot: int",
                        &ctx.source_code[node.start_byte()..node.end_byte()]
                    ),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            parse_arithmetic_expression(ctx, &node)
        }
        "negative_expr" | "abs_value" | "sub_arith_expr" | "factorial_expr" | "toInt_expr" => {
            parse_unary_expression(ctx, &node)
        }
        "product_expr" | "sum_expr" | "exponent" => parse_binary_expression(ctx, &node),
        "comparison_expr" => {
            if ctx.typechecking_context == TypecheckingContext::Arithmetic {
                ctx.record_error(RecoverableParseError::new(
                    format!(
                        "Type error: {}\n\tExpected: int\n\tGot: comparison expression",
                        &ctx.source_code[node.start_byte()..node.end_byte()]
                    ),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            parse_comparison_expression(ctx, &node)
        }
        "all_different_comparison" => {
            if ctx.typechecking_context == TypecheckingContext::Arithmetic {
                ctx.record_error(RecoverableParseError::new(
                    format!("Type error: {}\n\tExpected: arithmetic expression\n\tGot: comparison expression", &ctx.source_code[node.start_byte()..node.end_byte()]),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            ctx.typechecking_context = TypecheckingContext::Matrix;
            parse_all_different_comparison(ctx, &node)
        }
        "all_different_except_comparison" => {
            if ctx.typechecking_context == TypecheckingContext::Arithmetic {
                ctx.record_error(RecoverableParseError::new(
                    format!("Type error: {}\n\tExpected: arithmetic expression\n\tGot: comparison expression", &ctx.source_code[node.start_byte()..node.end_byte()]),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            ctx.typechecking_context = TypecheckingContext::Matrix;
            parse_all_different_except_comparison(ctx, &node)
        }
        "global_cardinality_comparison" => {
            if ctx.typechecking_context == TypecheckingContext::Arithmetic {
                ctx.record_error(RecoverableParseError::new(
                    format!("Type error: {}\n\tExpected: arithmetic expression\n\tGot: comparison expression", &ctx.source_code[node.start_byte()..node.end_byte()]),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            parse_global_cardinality_comparison(ctx, &node)
        }
        "annotation_expr" | "type_annotation" | "domain_annotation" => {
            parse_annotation_expression(ctx, &node)
        }
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Unexpected expression type: '{}'", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Parse a multiset and a member of its element type, irrespective of the integer result.
fn parse_frequency(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(source) = field!(recover, ctx, node, "multiset") else {
        return Ok(None);
    };
    let Some(member) = field!(recover, ctx, node, "member") else {
        return Ok(None);
    };
    let mut operand = |node| {
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let result = parse_expression(ctx, node);
        ctx.typechecking_context = TypecheckingContext::Arithmetic;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        result
    };
    let Some(m) = operand(source)? else {
        return Ok(None);
    };
    let Some(x) = operand(member)? else {
        return Ok(None);
    };
    match m.try_return_type() {
        Some(ReturnType::MSet(inner)) => {
            if let Some(actual) = x.try_return_type()
                && !type_accepts(&inner, &actual)
            {
                ctx.record_error(RecoverableParseError::new(
                    format!("freq expects an element of type {inner}, got {actual}"),
                    Some(member.range()),
                ));
                return Ok(None);
            }
        }
        Some(ReturnType::Unknown) | None => {}
        Some(actual) => {
            ctx.record_error(RecoverableParseError::new(
                format!("freq expects a multiset, got {actual}"),
                Some(source.range()),
            ));
            return Ok(None);
        }
    }
    Ok(Some(Expression::Freq(
        Metadata::new(),
        Moo::new(m),
        Moo::new(x),
    )))
}

/// Parse an integer expression and set the expected types of its operands.
fn parse_arithmetic_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    ctx.typechecking_context = TypecheckingContext::Arithmetic;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let Some(inner) = named_child!(recover, ctx, node) else {
        return Ok(None);
    };
    match inner.kind() {
        "atom" => parse_atom(ctx, &inner),
        "negative_expr" | "abs_value" | "sub_arith_expr" | "factorial_expr" => {
            parse_unary_expression(ctx, &inner)
        }
        "freq_expr" => parse_frequency(ctx, &inner),
        "toInt_expr" => {
            // add special handling for toInt, as it is arithmetic but takes a non-arithmetic operand
            ctx.typechecking_context = TypecheckingContext::Unknown;
            parse_unary_expression(ctx, &inner)
        }
        "exponent" | "product_expr" | "sum_expr" => parse_binary_expression(ctx, &inner),
        "list_combining_expr_arith" => {
            ctx.inner_typechecking_context = TypecheckingContext::Arithmetic;
            parse_list_combining_expression(ctx, &inner)
        }
        "aggregate_expr" => {
            ctx.inner_typechecking_context = TypecheckingContext::Arithmetic;
            parse_quantifier_or_aggregate_expr(ctx, &inner)
        }
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected arithmetic expression, found: {}", inner.kind()),
                Some(inner.range()),
            ));
            Ok(None)
        }
    }
}

/// Choose the operand context for a comparison.
fn parse_comparison_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(inner) = named_child!(recover, ctx, node) else {
        return Ok(None);
    };
    match inner.kind() {
        "arithmetic_comparison" => {
            // <, <=, >, >= work on any orderable type (everything except unnamed types, which
            // don't support ordering); typechecking of operands is handled within
            // parse_binary_expression, same as equality.
            ctx.typechecking_context = TypecheckingContext::Unknown;
            parse_binary_expression(ctx, &inner)
        }
        "equality_comparison" => {
            // Equality works on any type, typechecking of operands will be handled within parse_binary_expression
            ctx.typechecking_context = TypecheckingContext::Unknown;
            parse_binary_expression(ctx, &inner)
        }
        "set_comparison" => {
            // Membership and containment both admit several collection types.
            ctx.typechecking_context = TypecheckingContext::Unknown;
            parse_binary_expression(ctx, &inner)
        }
        "sequence_comparison" => {
            // Sequence comparisons (substring/subsequence) require sequence operands
            ctx.typechecking_context = TypecheckingContext::Sequence;
            parse_binary_expression(ctx, &inner)
        }
        "all_different_comparison" => {
            ctx.typechecking_context = TypecheckingContext::Matrix;
            parse_all_different_comparison(ctx, &inner)
        }
        "all_different_except_comparison" => {
            ctx.typechecking_context = TypecheckingContext::Matrix;
            parse_all_different_except_comparison(ctx, &inner)
        }
        "global_cardinality_comparison" => parse_global_cardinality_comparison(ctx, &inner),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected comparison expression, found '{}'", inner.kind()),
                Some(inner.range()),
            ));
            Ok(None)
        }
    }
}

fn parse_boolean_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    ctx.typechecking_context = TypecheckingContext::Boolean;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let Some(inner) = named_child!(recover, ctx, node) else {
        return Ok(None);
    };
    match inner.kind() {
        "atom" | "table" | "negative_table" | "short_table" => parse_atom(ctx, &inner),
        "active_expr" => parse_active_expression(ctx, &inner),
        "not_expr" | "sub_bool_expr" => parse_unary_expression(ctx, &inner),
        "and_expr" | "or_expr" => parse_boolean_chain(ctx, inner),
        "implication" | "iff_expr" => parse_binary_expression(ctx, &inner),
        "list_combining_expr_bool" => {
            ctx.inner_typechecking_context = TypecheckingContext::Boolean;
            parse_list_combining_expression(ctx, &inner)
        }
        "quantifier_expr" => parse_quantifier_or_aggregate_expr(ctx, &inner),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected boolean expression, found '{}'", inner.kind()),
                Some(inner.range()),
            ));
            Ok(None)
        }
    }
}

/// Read a left-associated chain as one conjunction or disjunction. Recursing on each
/// operator also builds a deeply nested matrix for subsequent traversals of the model.
fn parse_boolean_chain(
    ctx: &mut ParseContext,
    mut node: Node,
) -> Result<Option<Expression>, FatalParseError> {
    let conjunction = node.kind() == "and_expr";
    let name = if conjunction { "and" } else { "or" };
    let mut operands = Vec::new();
    loop {
        let Some(op) = field!(recover, ctx, node, "operator") else {
            return Ok(None);
        };
        ctx.add_span_and_doc_hover(&op, name, SymbolKind::Function, None, None);
        let Some(right) = field!(recover, ctx, node, "right") else {
            return Ok(None);
        };
        operands.push(right);
        let Some(left) = field!(recover, ctx, node, "left") else {
            return Ok(None);
        };
        if left.kind() == "bool_expr"
            && let Some(inner) = left.named_child(0)
            && inner.kind() == node.kind()
        {
            node = inner;
        } else {
            operands.push(left);
            break;
        }
    }

    let mut terms = Vec::with_capacity(operands.len());
    for operand in operands.into_iter().rev() {
        ctx.typechecking_context = TypecheckingContext::Boolean;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let Some(term) = parse_expression(ctx, operand)? else {
            return Ok(None);
        };
        terms.push(term);
    }
    ctx.typechecking_context = TypecheckingContext::Boolean;
    let args = Moo::new(conjure_cp_core::into_matrix_expr![terms; domain_int!(1..)]);
    let operator = if conjunction {
        Expression::And
    } else {
        Expression::Or
    };
    Ok(Some(operator(Metadata::new(), args)))
}

/// Parse a test for the active alternative of a variant.
fn parse_active_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(variant_node) = field!(recover, ctx, node, "variant") else {
        return Ok(None);
    };
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    let variant = parse_expression(ctx, variant_node)?;
    ctx.typechecking_context = saved_context;
    let Some(variant) = variant else {
        return Ok(None);
    };
    let Some(name_node) = field!(recover, ctx, node, "name") else {
        return Ok(None);
    };
    let name = conjure_cp_core::ast::Name::user(
        &ctx.source_code[name_node.start_byte()..name_node.end_byte()],
    );
    let ReturnType::Variant(entries) = variant.return_type() else {
        ctx.record_error(RecoverableParseError::new(
            format!("active expects a variant, got {variant}"),
            Some(node.range()),
        ));
        return Ok(None);
    };
    if !entries.iter().any(|entry| entry.name == name) {
        ctx.record_error(RecoverableParseError::new(
            format!("unknown variant field `{name}`"),
            Some(name_node.range()),
        ));
        return Ok(None);
    }
    Ok(Some(Expression::Active(
        Metadata::new(),
        Moo::new(variant),
        name,
    )))
}

/// Parse a scalar aggregate, checking the rank even if its argument is named.
fn parse_list_combining_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(operator_node) = field!(recover, ctx, node, "operator") else {
        return Ok(None);
    };
    let operator_str = &ctx.source_code[operator_node.start_byte()..operator_node.end_byte()];

    let Some(arg_node) = field!(recover, ctx, node, "arg") else {
        return Ok(None);
    };
    ctx.typechecking_context = TypecheckingContext::Aggregate;
    let Some(inner) = parse_expression(ctx, arg_node)? else {
        return Ok(None);
    };

    let invalid = match matrix_operand_type(&inner) {
        Some(ReturnType::Matrix(element)) if matches!(*element, ReturnType::Matrix(_)) => {
            Some("a matrix of rows")
        }
        Some(ReturnType::Set(element) | ReturnType::MSet(element)) => {
            let expected = if ctx.inner_typechecking_context == TypecheckingContext::Boolean {
                ReturnType::Bool
            } else {
                ReturnType::Int
            };
            if !type_accepts(&expected, &element) {
                ctx.record_error(RecoverableParseError::new(
                    format!("{operator_str} expects elements of type {expected}, got {element}"),
                    Some(arg_node.range()),
                ));
                return Ok(None);
            }
            None
        }
        Some(ReturnType::Int | ReturnType::Bool) => Some("a scalar"),
        _ => None,
    };
    if let Some(actual) = invalid {
        ctx.record_error(RecoverableParseError::new(
            format!("{operator_str} expects a one-dimensional matrix or collection, got {actual}"),
            Some(arg_node.range()),
        ));
        return Ok(None);
    }

    let skip_operator = list_combining_skip_operator(operator_str);
    let inner = set_comprehension_skip_operator(inner, skip_operator);

    let expr = match operator_str {
        "and" => Ok(Some(Expression::And(Metadata::new(), Moo::new(inner)))),
        "or" => Ok(Some(Expression::Or(Metadata::new(), Moo::new(inner)))),
        "sum" => Ok(Some(Expression::Sum(Metadata::new(), Moo::new(inner)))),
        "product" => Ok(Some(Expression::Product(Metadata::new(), Moo::new(inner)))),
        "min" => Ok(Some(Expression::Min(Metadata::new(), Moo::new(inner)))),
        "max" => Ok(Some(Expression::Max(Metadata::new(), Moo::new(inner)))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Invalid operator: '{operator_str}'"),
                Some(operator_node.range()),
            ));
            Ok(None)
        }
    };

    if expr.is_ok() {
        ctx.add_span_and_doc_hover(
            &operator_node,
            operator_str,
            SymbolKind::Function,
            None,
            None,
        );
    }

    expr
}

/// Parse the argument of `allDifferent`.
fn parse_all_different_comparison(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(arg_node) = field!(recover, ctx, node, "arg") else {
        return Ok(None);
    };
    let Some(inner) = parse_expression(ctx, arg_node)? else {
        return Ok(None);
    };

    let operator_node = node
        .child_by_field_name("operator")
        .unwrap_or_else(|| node.child(0).unwrap());

    ctx.add_span_and_doc_hover(
        &operator_node,
        ALL_DIFFERENT,
        SymbolKind::Function,
        None,
        None,
    );
    Ok(Some(Expression::AllDifferent(
        Metadata::new(),
        Moo::new(inner),
    )))
}

/// Parse the matrix and the exempt value of `allDifferentExcept`.
fn parse_all_different_except_comparison(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let operator_node = node
        .child_by_field_name("operator")
        .unwrap_or_else(|| node.child(0).unwrap());

    let Some(matrix_node) = field!(recover, ctx, node, "matrix") else {
        return Ok(None);
    };
    let Some(except_node) = field!(recover, ctx, node, "except") else {
        return Ok(None);
    };

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    let Some(matrix) = parse_table_operand(ctx, &matrix_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(except) = parse_table_operand(ctx, &except_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    ctx.typechecking_context = saved_context;

    ctx.add_span_and_doc_hover(
        &operator_node,
        ALL_DIFFERENT_EXCEPT,
        SymbolKind::Function,
        None,
        None,
    );
    Ok(Some(Expression::AllDifferentExcept(
        Metadata::new(),
        Moo::new(matrix),
        Moo::new(except),
    )))
}

/// Parse occurrence bounds indexed by the input element type.
fn parse_global_cardinality_comparison(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(operator_node) = field!(recover, ctx, node, "operator") else {
        return Ok(None);
    };
    let operator = &ctx.source_code[operator_node.byte_range()];
    let Some(variables_node) = field!(recover, ctx, node, "variables") else {
        return Ok(None);
    };
    let Some(counts_node) = field!(recover, ctx, node, "arg2") else {
        return Ok(None);
    };
    if node.child_by_field_name("arg3").is_some() {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Use {operator}(xs, function(value --> count, ...)) instead of separate lists."
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }
    let mut operand = |node| {
        let saved = (ctx.typechecking_context, ctx.inner_typechecking_context);
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let before = ctx.errors.len();
        let result = parse_expression(ctx, node);
        (ctx.typechecking_context, ctx.inner_typechecking_context) = saved;
        for error in &mut ctx.errors[before..] {
            error.msg = format!("Invalid argument to {operator}. {}", error.msg);
        }
        result
    };
    let Some(variables) = operand(variables_node)? else {
        return Ok(None);
    };
    let Some(counts) = operand(counts_node)? else {
        return Ok(None);
    };
    let element = match variables.try_return_type() {
        Some(ReturnType::Matrix(element)) => *element,
        None | Some(ReturnType::Unknown) => ReturnType::Unknown,
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("{operator} expects a matrix as its first argument"),
                Some(variables_node.range()),
            ));
            return Ok(None);
        }
    };
    let expected = ReturnType::Function(Box::new(element.clone()), Box::new(ReturnType::Int));
    let entries = conjure_cp_core::ast::eval::function_mappings(&counts);
    let valid = counts
        .try_return_type()
        .is_none_or(|ty| type_accepts(&expected, &ty))
        && entries.as_ref().is_none_or(|entries| {
            entries.iter().all(|(key, image)| {
                key.try_return_type()
                    .is_none_or(|ty| type_accepts(&element, &ty))
                    && image
                        .try_return_type()
                        .is_none_or(|ty| type_accepts(&ReturnType::Int, &ty))
            })
        });
    if !valid {
        ctx.record_error(RecoverableParseError::new(
            format!("{operator} expects a function from the element type of its first argument to non-negative integers. Use {operator}(xs, function(value --> count, ...))."),
            Some(counts_node.range()),
        ));
        return Ok(None);
    }
    if let Some(n) = entries
        .as_deref()
        .and_then(conjure_cp_core::ast::eval::negative_occurrence_bound)
    {
        ctx.record_error(RecoverableParseError::new(
            format!("{operator} expects non-negative counts, got {n}"),
            Some(counts_node.range()),
        ));
        return Ok(None);
    }
    ctx.add_span_and_doc_hover(&operator_node, operator, SymbolKind::Function, None, None);
    let make = match operator {
        AT_LEAST => Expression::AtLeast,
        AT_MOST => Expression::AtMost,
        GLOBAL_CARDINALITY => Expression::GlobalCardinality,
        _ => unreachable!("grammar restricts occurrence operators"),
    };
    Ok(Some(make(
        Metadata::new(),
        Moo::new(variables),
        Moo::new(counts),
    )))
}

/// Does the right operand of `in` name a domain? The grammar cannot
/// distinguish a restricted enum from a lookup such as `f(i)`.
fn membership_domain_node<'tree>(ctx: &ParseContext, right: Node<'tree>) -> Option<Node<'tree>> {
    if right.kind() == "membership_domain" {
        return Some(right);
    }
    let node = if right.kind() == "atom" {
        right.named_child(0)?
    } else {
        right
    };
    let name = match node.kind() {
        "identifier" => node,
        "apply_expr" => node.child_by_field_name("function")?,
        _ => return None,
    };
    if name.kind() != "identifier" {
        return None;
    }
    let name = Name::user(&ctx.source_code[name.byte_range()]);
    let declaration = ctx.symbols.as_ref()?.read().lookup(&name)?;
    match &*declaration.kind() {
        DeclarationKind::EnumeratedType(_) => Some(node),
        DeclarationKind::DomainLetting(_) | DeclarationKind::UnnamedType(_)
            if node.kind() == "identifier" =>
        {
            Some(node)
        }
        _ => None,
    }
}

/// Give matrices one type layer per axis. Ranges and collection attributes
/// affect domain membership, but do not enter a type check.
fn domain_type(domain: &DomainPtr) -> ReturnType {
    if let Some((element, indices)) = domain.as_matrix() {
        return indices.iter().fold(domain_type(&element), |ty, _| {
            ReturnType::Matrix(Box::new(ty))
        });
    }
    domain.return_type()
}

/// A domain tests a whole value. In particular, for a domain of sets
/// the left operand must itself be a set.
fn domain_membership(
    ctx: &mut ParseContext,
    node: &Node,
    member: Expression,
    domain: DomainPtr,
) -> Result<Option<Expression>, FatalParseError> {
    let actual = matrix_comparison_type(
        &member,
        member.try_return_type().unwrap_or(ReturnType::Unknown),
    );
    let expected = domain_type(&domain);
    if !type_accepts(&expected, &actual) {
        ctx.record_error(RecoverableParseError::new(
            format!("Cannot test membership of {actual} in a domain of type {expected}"),
            Some(node.range()),
        ));
        return Ok(None);
    }
    Ok(Some(Expression::InDomain(
        Metadata::new(),
        Moo::new(member),
        domain,
    )))
}

/// Check a membership test against the type of a collection entry.
/// A function contains pairs and a partition contains sets.
fn accepts_member(source: &ReturnType, member: &ReturnType) -> bool {
    use ReturnType::{Function, MSet, Partition, Relation, Set, Tuple, Unknown};
    let item = match source {
        Set(t) | MSet(t) => *t.clone(),
        Function(k, v) => Tuple(vec![*k.clone(), *v.clone()]),
        Relation(fields) if fields.is_empty() || fields == &[Unknown] => {
            return matches!(member, Tuple(_) | Unknown);
        }
        Relation(fields) => Tuple(fields.clone()),
        Partition(t) => Set(t.clone()),
        ReturnType::Int
        | ReturnType::Bool
        | ReturnType::EnumeratedType(_)
        | ReturnType::UnnamedType(_) => return false,
        _ => return true,
    };
    item.merge_literal_type(member.clone()).is_some()
}

/// Parse a unary operator, folding signed integer literals within the supported range.
fn parse_unary_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let saved_context = ctx.typechecking_context;
    if node.kind() == "abs_value" {
        // Bars are overloaded for numeric absolute value and collection cardinality.
        ctx.typechecking_context = TypecheckingContext::Unknown;
    }
    let Some(expr_node) = field!(recover, ctx, node, "expression") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    if node.kind() == "negative_expr" {
        let operand = &ctx.source_code[expr_node.byte_range()];
        if operand.parse::<u32>() == Ok(i32::MIN.unsigned_abs()) {
            return Ok(Some(i32::MIN.into()));
        }
    }
    let Some(inner) = parse_expression(ctx, expr_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    ctx.typechecking_context = saved_context;

    match node.kind() {
        "negative_expr" => {
            if let Expression::Atomic(_, Atom::Literal(Literal::Int(value))) = inner {
                if let Some(negated) = value.checked_neg() {
                    Ok(Some(negated.into()))
                } else {
                    ctx.record_error(RecoverableParseError::new(
                        "Integer negation is outside the supported range".to_owned(),
                        Some(node.range()),
                    ));
                    Ok(None)
                }
            } else {
                Ok(Some(Expression::Neg(Metadata::new(), Moo::new(inner))))
            }
        }
        "abs_value" => {
            let constructor = match inner.try_return_type().unwrap_or(ReturnType::Unknown) {
                ReturnType::Matrix(_)
                | ReturnType::Set(_)
                | ReturnType::MSet(_)
                | ReturnType::Sequence(_)
                | ReturnType::Function(_, _)
                | ReturnType::Relation(_)
                | ReturnType::Partition(_)
                | ReturnType::Permutation(_) => Expression::Card,
                ReturnType::Int | ReturnType::Unknown => Expression::Abs,
                other => {
                    ctx.record_error(RecoverableParseError::new(
                        format!("Expected an integer or collection between bars, got {other}"),
                        Some(expr_node.range()),
                    ));
                    return Ok(None);
                }
            };
            Ok(Some(constructor(Metadata::new(), Moo::new(inner))))
        }
        "not_expr" => Ok(Some(Expression::Not(Metadata::new(), Moo::new(inner)))),
        "toInt_expr" => {
            if let Some(ty) = inner.try_return_type()
                && !type_accepts(&ReturnType::Bool, &ty)
            {
                ctx.record_error(RecoverableParseError::new(
                    format!("toInt expects a Boolean, got {ty}"),
                    Some(expr_node.range()),
                ));
                return Ok(None);
            }
            let to_int_keyword_node = child!(node, 0, "toInt");
            ctx.add_span_and_doc_hover(
                &to_int_keyword_node,
                "toInt",
                SymbolKind::Function,
                None,
                None,
            );
            Ok(Some(Expression::ToInt(Metadata::new(), Moo::new(inner))))
        }
        "factorial_expr" => {
            // looking for the operator node (either '!' at the end or 'factorial' at the start) to add hover info
            if let Some(op_node) = (0..node.child_count())
                .filter_map(|i| node.child(i))
                .find(|c| matches!(c.kind(), "!" | "factorial"))
            {
                ctx.add_span_and_doc_hover(
                    &op_node,
                    "post_factorial",
                    SymbolKind::Function,
                    None,
                    None,
                );
            }

            if !require_int_operand(ctx, &expr_node, &inner) {
                return Ok(None);
            }
            if inner.category_of() == Category::Decision {
                ctx.record_error(RecoverableParseError::new(
                    "factorial requires a known integer argument".to_owned(),
                    Some(expr_node.range()),
                ));
                return Ok(None);
            }
            Ok(Some(Expression::Factorial(
                Metadata::new(),
                Moo::new(inner),
            )))
        }
        "sub_bool_expr" | "sub_arith_expr" => Ok(Some(inner)),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Unrecognised unary operation: '{}'", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// A declared matrix can carry several indices in one domain. A literal has one
/// matrix constructor per axis. Compare both using one type layer per axis.
fn matrix_comparison_type(expr: &Expression, inferred: ReturnType) -> ReturnType {
    if let Expression::TypeAnnotation(_, _, domain) | Expression::DomainAnnotation(_, _, domain) =
        expr
    {
        return domain_type(domain);
    }
    if !matches!(inferred, ReturnType::Matrix(_)) || expr.is_matrix_literal() {
        return inferred;
    }
    expr.domain_of()
        .as_ref()
        .map(domain_type)
        .unwrap_or(inferred)
}

/// Parse the operands in the type context of their operator.
pub fn parse_binary_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(op_node) = field!(recover, ctx, node, "operator") else {
        return Ok(None);
    };
    let op_str = &ctx.source_code[op_node.start_byte()..op_node.end_byte()];

    let saved_ctx = ctx.typechecking_context;

    // Minus spells both arithmetic subtraction and set difference, so neither operand can be held
    // to the arithmetic context until the operand types say which one this is.
    if op_str == "-" {
        ctx.typechecking_context = TypecheckingContext::Unknown;
    }

    // parse left operand
    let Some(left_node) = field!(recover, ctx, node, "left") else {
        return Ok(None);
    };
    let Some(left) = parse_expression(ctx, left_node)? else {
        return Ok(None);
    };

    // reset context, if needed
    ctx.typechecking_context = saved_ctx;

    // Equality/inequality/ordering: enforce right operand to match left operand type when
    // inferable. Ordering (<, <=, >, >=) works on any orderable type now, the same as equality,
    // so it needs the same operand-matching check.
    if matches!(op_str, "=" | "!=" | "<" | "<=" | ">" | ">=") {
        ctx.typechecking_context = inferred_context_from_expression(&left);
    }

    if op_str == "-" {
        ctx.typechecking_context = TypecheckingContext::Unknown;
    }

    // parse right operand
    let Some(right_node) = field!(recover, ctx, node, "right") else {
        return Ok(None);
    };
    if op_str == "in"
        && let Some(domain_node) = membership_domain_node(ctx, right_node)
    {
        let Some(domain) = parse_domain(ctx, domain_node)? else {
            return Ok(None);
        };
        ctx.add_span_and_doc_hover(&op_node, "L_in", SymbolKind::Function, None, None);
        return domain_membership(ctx, node, left, domain);
    }
    let Some(right) = parse_expression(ctx, right_node)? else {
        return Ok(None);
    };

    // restore original contexts for parent expression parsing
    ctx.typechecking_context = saved_ctx;

    if matches!(op_str, "=" | "!=" | "<" | "<=" | ">" | ">=") {
        // Parameter-dependent local lettings may not have a domain yet. Only check types
        // that can already be inferred, without requiring their domains to resolve.
        let left_type = left.try_return_type().unwrap_or(ReturnType::Unknown);
        let right_type = right.try_return_type().unwrap_or(ReturnType::Unknown);
        let unnamed = matches!(left_type, ReturnType::UnnamedType(_))
            || matches!(right_type, ReturnType::UnnamedType(_));
        let ordering = matches!(op_str, "<" | "<=" | ">" | ">=");
        if unnamed && ordering {
            ctx.record_error(RecoverableParseError::new(
                "Unnamed types do not support ordering".to_string(),
                Some(node.range()),
            ));
            return Ok(None);
        }
        let enumerated = matches!(left_type, ReturnType::EnumeratedType(_))
            || matches!(right_type, ReturnType::EnumeratedType(_));
        let matrix = matches!(left_type, ReturnType::Matrix(_))
            || matches!(right_type, ReturnType::Matrix(_));
        let (left_type, right_type) = if matrix {
            (
                matrix_comparison_type(&left, left_type),
                matrix_comparison_type(&right, right_type),
            )
        } else {
            (left_type, right_type)
        };
        if ((unnamed || enumerated || (ordering && matrix))
            && !type_accepts(&left_type, &right_type))
            || (!ordering
                && left_type
                    .clone()
                    .merge_literal_type(right_type.clone())
                    .is_none())
        {
            ctx.record_error(RecoverableParseError::new(
                format!("Cannot compare different types: {left_type} and {right_type}"),
                Some(node.range()),
            ));
            return Ok(None);
        }
    }

    if matches!(op_str, "subset" | "subsetEq" | "supset" | "supsetEq") {
        use ReturnType::{Function, MSet, Relation, Set, Unknown};
        let lhs = left.try_return_type().unwrap_or(Unknown);
        let rhs = right.try_return_type().unwrap_or(Unknown);
        let collection =
            |ty: &ReturnType| matches!(ty, Set(_) | MSet(_) | Function(..) | Relation(_) | Unknown);
        if !collection(&lhs)
            || !collection(&rhs)
            || !(type_accepts(&lhs, &rhs) || type_accepts(&rhs, &lhs))
        {
            ctx.record_error(RecoverableParseError::new(
                format!("{op_str} expects two compatible sets, multisets, functions or relations, got {lhs} and {rhs}"),
                Some(node.range()),
            ));
            return Ok(None);
        }
    }

    let mut doc_name = "";
    let expr = match op_str {
        // NB: We are deliberately setting the index domain to 1.., not 1..2.
        // Semantically, this means "a list that can grow/shrink arbitrarily".
        // This is expected by rules which will modify the terms of the sum expression
        // (e.g. by partially evaluating them).
        "+" => {
            doc_name = "L_Plus";
            Ok(Some(Expression::Sum(
                Metadata::new(),
                Moo::new(matrix_expr![left, right; domain_int!(1..)]),
            )))
        }
        "-" => {
            doc_name = "L_Minus";
            let collection = |e: &Expression| {
                matches!(
                    e.try_return_type(),
                    Some(ReturnType::MSet(_) | ReturnType::Relation(_))
                )
            };
            if collection(&left) || collection(&right) {
                let lhs = left.try_return_type().unwrap_or(ReturnType::Unknown);
                let rhs = right.try_return_type().unwrap_or(ReturnType::Unknown);
                if !(type_accepts(&lhs, &rhs) || type_accepts(&rhs, &lhs)) {
                    ctx.record_error(RecoverableParseError::new(
                        format!("Expected compatible multisets or relations, got {lhs} and {rhs}"),
                        Some(node.range()),
                    ));
                    return Ok(None);
                }
                Ok(Some(Expression::Difference(
                    Metadata::new(),
                    Moo::new(left),
                    Moo::new(right),
                )))
            } else if is_set_valued(&left) || is_set_valued(&right) {
                Ok(Some(Expression::Difference(
                    Metadata::new(),
                    Moo::new(left),
                    Moo::new(right),
                )))
            } else {
                // Subtraction, so the operands do have to be integers. The arithmetic context
                // could not be imposed while parsing them, since it would have rejected the set
                // operands that make this a difference instead.
                if !require_int_operand(ctx, &left_node, &left)
                    || !require_int_operand(ctx, &right_node, &right)
                {
                    return Ok(None);
                }
                Ok(Some(Expression::Minus(
                    Metadata::new(),
                    Moo::new(left),
                    Moo::new(right),
                )))
            }
        }
        "*" => {
            doc_name = "L_Times";
            Ok(Some(Expression::Product(
                Metadata::new(),
                Moo::new(matrix_expr![left, right; domain_int!(1..)]),
            )))
        }
        "**" => {
            doc_name = "L_Pow";
            Ok(Some(Expression::UnsafePow(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "/" => {
            //TODO: add checks for if division is safe or not
            doc_name = "L_Div";
            Ok(Some(Expression::UnsafeDiv(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "%" => {
            //TODO: add checks for if mod is safe or not
            doc_name = "L_Mod";
            Ok(Some(Expression::UnsafeMod(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }

        "=" => {
            doc_name = "L_Eq"; //no docs yet
            Ok(Some(Expression::Eq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "!=" => {
            doc_name = "L_Neq"; //no docs yet
            Ok(Some(Expression::Neq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "<=" => {
            doc_name = "L_Leq"; //no docs yet
            Ok(Some(Expression::Leq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        ">=" => {
            doc_name = "L_Geq"; //no docs yet
            Ok(Some(Expression::Geq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "<" => {
            doc_name = "L_Lt"; //no docs yet
            Ok(Some(Expression::Lt(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        ">" => {
            doc_name = "L_Gt"; //no docs yet
            Ok(Some(Expression::Gt(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }

        "->" => {
            doc_name = "L_Imply"; //no docs yet
            Ok(Some(Expression::Imply(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "<->" => {
            doc_name = "L_Iff"; //no docs yet
            Ok(Some(Expression::Iff(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "in" => {
            let member = left.try_return_type().unwrap_or(ReturnType::Unknown);
            let source = right.try_return_type().unwrap_or(ReturnType::Unknown);
            if !accepts_member(&source, &member) {
                ctx.record_error(RecoverableParseError::new(
                    format!("Cannot test membership of {member} in {source}"),
                    Some(node.range()),
                ));
                return Ok(None);
            }
            doc_name = "L_in";
            Ok(Some(Expression::In(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "subset" => {
            doc_name = "L_subset";
            Ok(Some(Expression::Subset(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "subsetEq" => {
            doc_name = "L_subsetEq";
            Ok(Some(Expression::SubsetEq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "supset" => {
            doc_name = "L_supset";
            Ok(Some(Expression::Supset(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "supsetEq" => {
            doc_name = "L_supsetEq";
            Ok(Some(Expression::SupsetEq(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "substring" => {
            doc_name = "L_substring";
            Ok(Some(Expression::Substring(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "subsequence" => {
            doc_name = "L_subsequence";
            Ok(Some(Expression::Subsequence(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "union" => {
            doc_name = "L_union";
            Ok(Some(Expression::Union(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        "intersect" => {
            doc_name = "L_intersect";
            Ok(Some(Expression::Intersect(
                Metadata::new(),
                Moo::new(left),
                Moo::new(right),
            )))
        }
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Invalid operator: '{op_str}'"),
                Some(op_node.range()),
            ));
            Ok(None)
        }
    };

    if expr.is_ok() {
        ctx.add_span_and_doc_hover(&op_node, doc_name, SymbolKind::Function, None, None);
    }

    expr
}

pub fn parse_annotation_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let annotation_node = if node.kind() == "annotation_expr" {
        let Some(inner) = named_child!(recover, ctx, node) else {
            return Ok(None);
        };
        inner
    } else {
        *node
    };

    let Some(left_node) = field!(recover, ctx, &annotation_node, "left") else {
        return Ok(None);
    };
    let left_node = if left_node.kind() == "annotation_subject" {
        let Some(inner) = named_child!(recover, ctx, &left_node) else {
            return Ok(None);
        };
        inner
    } else {
        left_node
    };
    let left_node = match left_node.kind() {
        "sub_arith_expr" | "sub_bool_expr" | "sub_atom_expr" => {
            let Some(inner) = field!(recover, ctx, &left_node, "expression") else {
                return Ok(None);
            };
            inner
        }
        _ => left_node,
    };
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    let left = match left_node.kind() {
        "constant" | "identifier" | "metavar" => parse_atom(ctx, &left_node)?,
        _ => parse_expression(ctx, left_node)?,
    };
    let Some(left) = left else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    ctx.typechecking_context = saved_context;

    let Some(operator_node) = field!(recover, ctx, &annotation_node, "operator") else {
        return Ok(None);
    };
    let operator_str = &ctx.source_code[operator_node.start_byte()..operator_node.end_byte()];

    let target = match annotation_node.kind() {
        "type_annotation" => "type",
        "domain_annotation" => "domain",
        other => {
            ctx.record_error(RecoverableParseError::new(
                format!("Unrecognised annotation expression: '{other}'"),
                Some(annotation_node.range()),
            ));
            return Ok(None);
        }
    };
    let Some(domain_node) = field!(recover, ctx, &annotation_node, target) else {
        return Ok(None);
    };
    let Some(domain) = parse_domain(ctx, domain_node)? else {
        return Ok(None);
    };
    let expected = domain_type(&domain);
    let actual =
        matrix_comparison_type(&left, left.try_return_type().unwrap_or(ReturnType::Unknown));
    if !type_accepts(&expected, &actual) {
        ctx.record_error(RecoverableParseError::new(
            format!("Type error in {operator_str} annotation: expected {expected}, got {actual}"),
            Some(annotation_node.range()),
        ));
        return Ok(None);
    }
    ctx.add_span_and_doc_hover(
        &operator_node,
        operator_str,
        SymbolKind::Function,
        None,
        None,
    );
    let annotate = if target == "type" {
        Expression::TypeAnnotation
    } else {
        Expression::DomainAnnotation
    };
    // The annotation supplies a type to its operand, but the resulting
    // value must also fit its context. An integer annotation cannot be
    // used on its own as a constraint.
    Ok(super::atom::typecheck_result(
        ctx,
        node,
        annotate(Metadata::new(), Moo::new(left), domain),
        saved_context,
        ctx.inner_typechecking_context,
    ))
}

fn inferred_context_from_expression(expr: &Expression) -> TypecheckingContext {
    // TODO: typechecking for index/slice expressions
    if matches!(
        expr,
        Expression::UnsafeIndex(_, _, _) | Expression::UnsafeSlice(_, _, _)
    ) {
        return TypecheckingContext::Unknown;
    }

    let Some(domain) = expr.domain_of() else {
        return TypecheckingContext::Unknown;
    };
    let Ok(ground) = domain.resolve() else {
        return TypecheckingContext::Unknown;
    };

    match ground.as_ref() {
        GroundDomain::Empty(_) => TypecheckingContext::Unknown,
        GroundDomain::Bool => TypecheckingContext::Boolean,
        GroundDomain::Int(_, _) => TypecheckingContext::Arithmetic,
        GroundDomain::Tuple(_, _) => TypecheckingContext::Tuple,
        GroundDomain::Record(_, _) => TypecheckingContext::Record,
        GroundDomain::Variant(_, _) => TypecheckingContext::Unknown,
        GroundDomain::Matrix(_, _, _) => TypecheckingContext::Matrix,
        GroundDomain::Sequence(_, _) => TypecheckingContext::Sequence,
        GroundDomain::Set(_, _) => TypecheckingContext::Set,
        GroundDomain::MSet(_, _) => TypecheckingContext::MSet,
        GroundDomain::EnumeratedType(_, _) | GroundDomain::UnnamedType(_) => {
            TypecheckingContext::Unknown
        }
        GroundDomain::Function(_, _, _) => TypecheckingContext::Function,
        GroundDomain::Relation(_, _) => TypecheckingContext::Relation,
        GroundDomain::Partition(_, _) => TypecheckingContext::Partition,
        GroundDomain::Permutation(_, _) => TypecheckingContext::Permutation,
    }
}

fn list_combining_skip_operator(operator_str: &str) -> Option<ACOperatorKind> {
    match operator_str {
        "and" => Some(ACOperatorKind::And),
        "or" => Some(ACOperatorKind::Or),
        "sum" => Some(ACOperatorKind::Sum),
        "product" => Some(ACOperatorKind::Product),
        // min/max are not true AC operators (no universal identity element), but still need
        // their own skip-operator tag so a symbolic guard inside `min([... | ...])` lowers
        // correctly (previously mapped to Sum, which silently substituted 0 for guarded-out
        // elements -- wrong for anything but a min/max whose correct answer happens to be <=/>= 0).
        "min" => Some(ACOperatorKind::Min),
        "max" => Some(ACOperatorKind::Max),
        _ => None,
    }
}

/// Only a matrix can pass its entries directly to an aggregate. A set must
/// remove duplicates first, including duplicates introduced by substitution.
fn set_comprehension_skip_operator(
    inner: Expression,
    skip_operator: Option<ACOperatorKind>,
) -> Expression {
    let Expression::Comprehension(meta, comprehension) = inner else {
        return inner;
    };
    if let Some(skip_operator) = skip_operator
        && comprehension.kind.is_matrix()
    {
        let mut comprehension = Moo::unwrap_or_clone(comprehension);
        comprehension.skip_operator = Some(skip_operator);
        Expression::Comprehension(meta, Moo::new(comprehension))
    } else {
        Expression::Comprehension(meta, comprehension)
    }
}

/// Whether `expr` is known to be set-valued, used to read `-` as set difference.
fn is_set_valued(expr: &Expression) -> bool {
    matches!(expr.try_return_type(), Some(ReturnType::Set(_)))
}

/// Reports a type error when an arithmetic operand is not an integer.
///
/// Returns whether the operand is acceptable.
fn require_int_operand(ctx: &mut ParseContext, node: &Node, expr: &Expression) -> bool {
    // An operand whose type cannot be worked out yet gets the benefit of the doubt.
    let Some(actual) = expr.try_return_type() else {
        return true;
    };
    if matches!(actual, ReturnType::Int | ReturnType::Unknown) {
        return true;
    }

    ctx.record_error(RecoverableParseError::new(
        format!(
            "Type error: {}\n\tExpected: int\n\tGot: {}",
            ctx.source_code[node.start_byte()..node.end_byte()].trim(),
            type_name(&actual)
        ),
        Some(node.range()),
    ));
    false
}

/// The bare name of a type, as type errors spell it: `partition`, not `partition of int`.
fn type_name(return_type: &ReturnType) -> &'static str {
    match return_type {
        ReturnType::Unknown => "unknown",
        ReturnType::Bool => "bool",
        ReturnType::Int => "int",
        ReturnType::Tuple(_) => "tuple",
        ReturnType::Record(_) => "record",
        ReturnType::Variant(_) => "variant",
        ReturnType::Matrix(_) => "matrix",
        ReturnType::Sequence(_) => "sequence",
        ReturnType::Set(_) => "set",
        ReturnType::MSet(_) => "mset",
        ReturnType::Function(_, _) => "function",
        ReturnType::Relation(_) => "relation",
        ReturnType::Partition(_) => "partition",
        ReturnType::Permutation(_) => "permutation",
        ReturnType::EnumeratedType(_) => "enum",
        ReturnType::UnnamedType(_) => "unnamed",
    }
}
