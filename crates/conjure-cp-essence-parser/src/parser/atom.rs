use std::collections::VecDeque;

use super::parameterised::{Argument, checked_value};
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::{FatalParseError, RecoverableParseError};
use crate::expression::{parse_annotation_expression, parse_binary_expression, parse_expression};
use crate::parser::ParseContext;
use crate::parser::abstract_literal::parse_abstract;
use crate::parser::comprehension::parse_comprehension;
use crate::parser::domain::parse_domain;
use crate::parser::dominance::parse_pareto_expression;
use crate::parser::global_constraints::{ELEMENT_ID, replacement_for};
use crate::util::{TypecheckingContext, named_children};
use crate::{field, named_child};

use conjure_cp_core::ast::{
    AbstractLiteral, Atom, DeclarationKind, Expression, Literal, Metadata, Moo, Name, ReturnType,
    SliceIndex, Typeable,
    categories::{Category, CategoryOf},
};

use tree_sitter::Node;
use ustr::Ustr;

/// Parses an atomic Essence expression.
pub fn parse_atom(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    if super::modules::handles(ctx, *node) {
        return super::modules::value(ctx, *node);
    }
    let tag = match node.kind() {
        "identifier" => Some(*node),
        "apply_expr" => node.child_by_field_name("function"),
        _ => None,
    };
    if let Some(constructor) = tag.and_then(|tag| ctx.constructor(tag)) {
        return constructor.parse(ctx, *node);
    }
    match node.kind() {
        "atom" | "primary_atom" | "sub_atom_expr" => {
            let Some(inner) = named_child!(recover, ctx, node) else {
                return Ok(None);
            };
            parse_atom(ctx, &inner)
        }
        "metavar" => {
            let Some(ident) = field!(recover, ctx, node, "identifier") else {
                return Ok(None);
            };
            let name_str = &ctx.source_code[ident.start_byte()..ident.end_byte()];
            Ok(Some(Expression::Metavar(
                Metadata::new(),
                Ustr::from(name_str),
            )))
        }
        "identifier" => {
            if let Some(def) = ctx.definition(*node) {
                ctx.record_error(def.requires_arguments(*node));
                return Ok(None);
            }
            let Some(var) = parse_variable(ctx, node)? else {
                return Ok(None);
            };
            Ok(Some(Expression::Atomic(Metadata::new(), var)))
        }
        "from_solution" => {
            if ctx.template.is_none() && ctx.root.kind() != "dominance_relation" {
                ctx.record_error(RecoverableParseError::new(
                    "fromSolution only allowed inside dominance relations".to_string(),
                    Some(node.range()),
                ));
                return Ok(None);
            }

            let Some(var_node) = field!(recover, ctx, node, "variable") else {
                return Ok(None);
            };
            // The name may be a formal. Check the argument after substitution.
            let Some(value) = parse_atom(ctx, &var_node)? else {
                return Ok(None);
            };
            let Expression::Atomic(_, inner @ Atom::Reference(_)) = value else {
                ctx.record_error(RecoverableParseError::new(
                    "fromSolution expects a variable".to_owned(),
                    Some(var_node.range()),
                ));
                return Ok(None);
            };

            if let Some(req) = &mut ctx.template
                && let Atom::Reference(r) = &inner
            {
                req.dominance = true;
                req.variables.push(r.ptr().clone());
            }
            Ok(Some(Expression::FromSolution(
                Metadata::new(),
                Moo::new(inner),
            )))
        }
        "pareto_expression" => parse_pareto_expression(ctx, node),
        "constant" => {
            let Some(lit) = parse_constant(ctx, node)? else {
                return Ok(None);
            };
            Ok(Some(Expression::Atomic(
                Metadata::new(),
                Atom::Literal(lit),
            )))
        }
        "matrix"
        | "record"
        | "variant"
        | "tuple"
        | "set_literal"
        | "mset_literal"
        | "sequence_literal"
        | "function_literal"
        | "relation_literal"
        | "partition_literal"
        | "permutation_literal" => {
            let Some(abs) = parse_abstract(ctx, node)? else {
                return Ok(None);
            };
            Ok(ctx.literal(*node, abs))
        }
        "if_expr" | "match_expr" => super::matching::parse(ctx, node),
        "catch_undefined_expr" => parse_catch_undefined_expression(ctx, node),
        "flatten" => parse_flatten(ctx, node),
        "element_id" => parse_element_id(ctx, node),
        "table" | "negative_table" | "short_table" => parse_table(ctx, node),
        "index_or_slice" => parse_index_or_slice(ctx, node),
        "annotation_expr" => parse_annotation_expression(ctx, node),
        // for now, assume is binary since powerset isn't implemented
        // TODO: add powerset support under "set_operation"
        "set_operation" => parse_binary_expression(ctx, node),
        "comprehension" => parse_comprehension(ctx, node),
        "defined_expr" | "range_expr" | "to_set_expr" | "to_mset_expr" | "to_relation_expr"
        | "perm_inverse_expr" => parse_function_unary_operator(ctx, node),
        "enum_operator" => {
            let Some(argument) = field!(recover, ctx, node, "argument") else {
                return Ok(None);
            };
            let saved = ctx.typechecking_context;
            ctx.typechecking_context = TypecheckingContext::Unknown;
            let parsed = parse_expression(ctx, argument);
            ctx.typechecking_context = saved;
            let Some(expression) = parsed? else {
                return Ok(None);
            };
            let ty = expression.return_type();
            if !matches!(ty, ReturnType::EnumeratedType(_))
                && !(ctx.template.is_some() && ty == ReturnType::Unknown)
            {
                ctx.record_error(RecoverableParseError::new(
                    "Expected an enum member".to_owned(),
                    Some(argument.range()),
                ));
                return Ok(None);
            }
            let Some(operator) = field!(recover, ctx, node, "operator") else {
                return Ok(None);
            };
            let constructor =
                if &ctx.source_code[operator.start_byte()..operator.end_byte()] == "pred" {
                    Expression::Pred
                } else {
                    Expression::Succ
                };
            Ok(Some(constructor(Metadata::new(), Moo::new(expression))))
        }
        "apply_expr" => parse_apply_expr(ctx, node),
        "image_expr" | "image_set_expr" | "pre_image_expr" | "inverse_expr" | "compose_expr" => {
            parse_function_binary_operator(ctx, node)
        }
        "restrict_expr" => parse_restrict_expr(ctx, node),
        "attribute_as_constraint_expr" => parse_attribute_as_constraint(ctx, node),
        "parts_expr" | "participants_expr" => parse_partition_unary_operator(ctx, node),
        "together_expr" | "apart_expr" | "party_expr" => parse_partition_binary_operator(ctx, node),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected atom, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Validate the matrix operand before inferring the flattened element type.
fn parse_flatten(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    // add error and return early if we're in a set context, since flatten doesn't produce sets
    if ctx.typechecking_context == TypecheckingContext::Set {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: set\n\tGot: flatten",
                ctx.source_code[node.start_byte()..node.end_byte()].trim()
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }

    let Some(expr_node) = field!(recover, ctx, node, "expression") else {
        return Ok(None);
    };
    // For flatten, the enclosing operator constrains the leaves, not the rows.
    let inner_context = ctx.inner_typechecking_context;
    let expected_leaf = expected_scalar_type(inner_context);
    if expected_leaf.is_some() {
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    }
    let parsed = parse_atom(ctx, &expr_node);
    ctx.inner_typechecking_context = inner_context;
    let Some(expr) = parsed? else {
        return Ok(None);
    };
    if let Some(ty) = expr.try_return_type()
        && !matches!(ty, ReturnType::Matrix(_) | ReturnType::Unknown)
    {
        ctx.record_error(RecoverableParseError::new(
            format!("flatten expects a matrix, got {ty}"),
            Some(expr_node.range()),
        ));
        return Ok(None);
    }
    if let Some(expected) = expected_leaf
        && let Some(actual) = mismatched_flatten_leaf(&expr, &expected)
    {
        ctx.record_error(RecoverableParseError::new(
            format!("Expected {expected} elements in flatten, got {actual}"),
            Some(expr_node.range()),
        ));
        return Ok(None);
    }

    if let Some(depth_node) = node.child_by_field_name("depth") {
        let Some(depth) = parse_int(ctx, &depth_node) else {
            return Ok(None);
        };
        if let Some(axes) = matrix_axis_types(&expr)
            && !matches!(usize::try_from(depth), Ok(n) if n < axes.len())
        {
            ctx.record_error(RecoverableParseError::new(
                format!(
                    "flatten depth {depth} requires at least {} axes, got {}",
                    i64::from(depth) + 1,
                    axes.len()
                ),
                Some(depth_node.range()),
            ));
            return Ok(None);
        }
        let depth_expression =
            Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(depth)));
        Ok(Some(Expression::Flatten(
            Metadata::new(),
            Some(Moo::new(depth_expression)),
            Moo::new(expr),
        )))
    } else {
        Ok(Some(Expression::Flatten(
            Metadata::new(),
            None,
            Moo::new(expr),
        )))
    }
}

/// Checks each literal row, including rows whose first element has the expected type.
fn mismatched_flatten_leaf(expr: &Expression, expected: &ReturnType) -> Option<ReturnType> {
    if let Expression::AbstractLiteral(_, AbstractLiteral::Matrix(elements, _)) = expr {
        return elements
            .iter()
            .find_map(|element| mismatched_flatten_leaf(element, expected));
    }
    let mut actual = expr.return_type();
    while let ReturnType::Matrix(inner) = actual {
        actual = *inner;
    }
    (actual != *expected && actual != ReturnType::Unknown).then_some(actual)
}

/// Dense rows are ordered collections. Sparse rows map positions to input values.
fn table_error(inputs: &Expression, rows: &Expression, sparse: bool) -> Option<String> {
    let input_type = match inputs.try_return_type()? {
        ReturnType::Matrix(t) | ReturnType::Sequence(t) => *t,
        ReturnType::Unknown => return None,
        other => {
            return Some(format!(
                "Expected a matrix or sequence of table inputs, got {other}"
            ));
        }
    };
    if sparse {
        let expected = ReturnType::Set(Box::new(ReturnType::Function(
            Box::new(ReturnType::Int),
            Box::new(input_type),
        )));
        if !type_accepts(&expected, &rows.try_return_type()?) {
            return Some(format!(
                "shortTable expects {expected}. Use {{function(position --> value, ...), ...}}."
            ));
        }
        if inputs.depends_on_application() || rows.depends_on_application() {
            return None;
        }
        return conjure_cp_core::ast::matrix::validate_short_table(inputs, rows)
            .err()
            .map(|error| error.to_string());
    }
    let row_type = match rows.try_return_type()? {
        ReturnType::Matrix(t) | ReturnType::Set(t) => *t,
        ReturnType::Unknown => return None,
        other => {
            return Some(format!(
                "Expected a matrix or set of table rows, got {other}"
            ));
        }
    };
    match row_type {
        ReturnType::Matrix(t) | ReturnType::Sequence(t) => {
            if !type_accepts(&input_type, &t) {
                return Some(format!(
                    "Expected table entries of type {input_type}, got {t}"
                ));
            }
        }
        ReturnType::Unknown => (),
        other => {
            return Some(format!(
                "Expected a matrix or sequence for each table row, got {other}"
            ));
        }
    }
    if inputs.depends_on_application() || rows.depends_on_application() {
        return None;
    }
    conjure_cp_core::ast::matrix::validate_table_width(inputs, rows)
        .err()
        .map(|error| error.to_string())
}

/// Parse table, negativeTable or shortTable.
fn parse_table(ctx: &mut ParseContext, node: &Node) -> Result<Option<Expression>, FatalParseError> {
    // add error and return early if we're in a set context, since tables aren't allowed there
    if ctx.typechecking_context == TypecheckingContext::Set {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: set\n\tGot: table",
                ctx.source_code[node.start_byte()..node.end_byte()].trim()
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }

    // the variables and rows can contain arbitrary expressions, so we temporarily set the context to Unknown to avoid typechecking errors
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(variables_node) = field!(recover, ctx, node, "variables") else {
        return Ok(None);
    };
    let Some(variables) = parse_table_operand(ctx, &variables_node)? else {
        return Ok(None);
    };

    let Some(rows_node) = field!(recover, ctx, node, "rows") else {
        return Ok(None);
    };
    let Some(rows) = parse_table_operand(ctx, &rows_node)? else {
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    if let Some(error) = table_error(&variables, &rows, node.kind() == "short_table") {
        ctx.record_error(RecoverableParseError::new(error, Some(rows_node.range())));
        return Ok(None);
    }

    match node.kind() {
        "table" => Ok(Some(Expression::Table(
            Metadata::new(),
            Moo::new(variables),
            Moo::new(rows),
        ))),
        "short_table" => Ok(Some(Expression::ShortTable(
            Metadata::new(),
            Moo::new(variables),
            Moo::new(rows),
        ))),
        "negative_table" => Ok(Some(Expression::NegativeTable(
            Metadata::new(),
            Moo::new(variables),
            Moo::new(rows),
        ))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!(
                    "Expected 'table', 'shortTable' or 'negativeTable', got: '{}'",
                    node.kind()
                ),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

pub fn parse_table_operand(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    match node.kind() {
        "identifier" | "constant" | "matrix" | "index_or_slice" | "flatten" => {
            parse_atom(ctx, node)
        }
        "sub_arith_expr" | "negative_expr" | "abs_value" | "factorial_expr" | "arithmetic_expr"
        | "product_expr" | "sum_expr" | "exponent" | "bool_expr" | "comparison_expr" => {
            parse_expression(ctx, *node)
        }
        _ => parse_expression(ctx, *node),
    }
}

fn parse_element_id(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    if ctx.typechecking_context == TypecheckingContext::Set {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: set\n\tGot: elementId",
                ctx.source_code[node.start_byte()..node.end_byte()].trim()
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(matrix_node) = field!(recover, ctx, node, "matrix") else {
        return Ok(None);
    };
    let Some(matrix) = parse_table_operand(ctx, &matrix_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    let Some(value_node) = field!(recover, ctx, node, "value") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(value) = parse_expression(ctx, value_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    let operator_node = node.child(0).unwrap();
    ctx.add_span_and_doc_hover(&operator_node, ELEMENT_ID, SymbolKind::Function, None, None);

    Ok(Some(Expression::ElementId(
        Metadata::new(),
        Moo::new(matrix),
        Moo::new(value),
    )))
}

/// Parses the single argument of a unary function-call-style operator (`defined`, `range`,
/// `toSet`, `toMSet`, `toRelation`): keyword immediately followed by a parenthesised argument.
/// The argument's type varies by operator (function, set, mset, relation), so typechecking
/// context is relaxed to `Unknown` while parsing it, mirroring `parse_flatten`/`parse_element_id`.
fn parse_function_unary_operator(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let field_name = if node.kind() == "perm_inverse_expr" {
        "permutation"
    } else {
        "function"
    };

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(function_node) = field!(recover, ctx, node, field_name) else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(function) = parse_expression(ctx, function_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    use ReturnType::{Function, MSet, Matrix, Permutation, Relation, Sequence, Set, Unknown};
    if let Some(ty) = function.try_return_type().filter(|ty| *ty != Unknown) {
        let expected = match node.kind() {
            "defined_expr" | "range_expr" if !matches!(ty, Function(..) | Sequence(_)) => {
                Some("a function or sequence")
            }
            "to_set_expr" if !matches!(ty, Function(..) | Matrix(_) | MSet(_) | Relation(_)) => {
                Some("a function, matrix, multiset or relation")
            }
            "to_mset_expr" if !matches!(ty, Function(..) | Set(_) | Relation(_)) => {
                Some("a function, set or relation")
            }
            "to_relation_expr" if !matches!(ty, Function(..)) => Some("a function"),
            "perm_inverse_expr" if !matches!(ty, Permutation(_)) => Some("a permutation"),
            _ => None,
        };
        if let Some(expected) = expected {
            let op = ctx.source_code[node.byte_range()]
                .split('(')
                .next()
                .unwrap_or_default()
                .trim();
            ctx.record_error(RecoverableParseError::new(
                format!("{op} expects {expected}, got {ty}"),
                Some(function_node.range()),
            ));
            return Ok(None);
        }
    }

    match node.kind() {
        "defined_expr" => Ok(Some(Expression::Defined(
            Metadata::new(),
            Moo::new(function),
        ))),
        "range_expr" => Ok(Some(Expression::Range(Metadata::new(), Moo::new(function)))),
        "to_set_expr" => Ok(Some(Expression::ToSet(Metadata::new(), Moo::new(function)))),
        "to_mset_expr" => Ok(Some(Expression::ToMSet(
            Metadata::new(),
            Moo::new(function),
        ))),
        "to_relation_expr" => Ok(Some(Expression::ToRelation(
            Metadata::new(),
            Moo::new(function),
        ))),
        "perm_inverse_expr" => Ok(Some(Expression::PermInverse(
            Metadata::new(),
            Moo::new(function),
        ))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected a function operator, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Check the arity and operand types before the predicate can be lifted into a domain.
fn attribute_argument_error(
    attr: &str,
    target: &Expression,
    bound: Option<&Expression>,
) -> Option<&'static str> {
    use ReturnType::{
        Function, Int, MSet, Matrix, Partition, Permutation, Relation, Sequence, Set, Unknown,
    };
    let bounded = matches!(
        attr,
        "size" | "minSize" | "maxSize" | "minOccur" | "maxOccur"
    );
    match (bounded, bound) {
        (true, None) => return Some("two arguments"),
        (false, Some(_)) => return Some("one argument"),
        (true, Some(n)) if !matches!(n.try_return_type()?, Int | Unknown) => {
            return Some("an integer bound");
        }
        _ => {}
    }

    match (attr, target.try_return_type()?) {
        (_, Unknown) => None,
        ("size" | "minSize" | "maxSize", ty) => match ty {
            Matrix(_) | Sequence(_) | Set(_) | MSet(_) | Function(..) | Relation(_)
            | Partition(_) | Permutation(_) => None,
            _ => Some("a collection"),
        },
        ("minOccur" | "maxOccur", ty) => (!matches!(ty, MSet(_))).then_some("a multiset"),
        ("total", ty) => (!matches!(ty, Function(..))).then_some("a function"),
        ("injective" | "surjective" | "bijective", ty) => {
            (!matches!(ty, Function(..) | Sequence(_))).then_some("a function or sequence")
        }
        (_, Relation(columns)) if columns.len() == 2 => None,
        _ => Some("a binary relation"),
    }
}

/// Parse an attribute predicate such as `reflexive(r)` or `size(s, 3)`.
fn parse_attribute_as_constraint(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(attr_node) = field!(recover, ctx, node, "attribute") else {
        return Ok(None);
    };
    let attr = Ustr::from(&ctx.source_code[attr_node.start_byte()..attr_node.end_byte()]);

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(target_node) = field!(recover, ctx, node, "target") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(target) = parse_expression(ctx, target_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    let value = match node.child_by_field_name("value") {
        Some(value_node) => match parse_expression(ctx, value_node)? {
            Some(value_expr) => Some(Moo::new(value_expr)),
            None => {
                ctx.typechecking_context = saved_context;
                return Ok(None);
            }
        },
        None => None,
    };

    ctx.typechecking_context = saved_context;

    if let Some(expected) = attribute_argument_error(attr.as_str(), &target, value.as_deref()) {
        ctx.record_error(RecoverableParseError::new(
            format!("{attr} expects {expected}"),
            Some(node.range()),
        ));
        return Ok(None);
    }

    // Constant folding can leave only the members seen in a parameter file.
    // Keep the universe that totality, surjectivity and relation attributes quantify over.
    let declared = target
        .with_value_lettings(|expr| match expr {
            Expression::Atomic(_, Atom::Reference(reference)) => {
                reference.ptr().as_given().map(|domain| domain.clone())
            }
            _ => None,
        })
        .flatten();
    Ok(Some(Expression::AttributeAsConstraint(
        Metadata::new(),
        Moo::new(target),
        attr,
        value,
        declared,
    )))
}

/// Check the partition and, for a binary operator, the participant or set of participants.
fn partition_operands(
    ctx: &mut ParseContext,
    node: &Node,
    partition: &Expression,
    first: Option<&Expression>,
) -> bool {
    let actual = partition.try_return_type().unwrap_or(ReturnType::Unknown);
    let expected = match actual {
        ReturnType::Partition(ty) => ty,
        ReturnType::Unknown => Box::new(ReturnType::Unknown),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected a partition, got {actual}"),
                Some(node.range()),
            ));
            return false;
        }
    };
    if let Some(ty) = first.and_then(Expression::try_return_type) {
        let expected = if node.kind() == "party_expr" {
            *expected
        } else {
            ReturnType::Set(expected)
        };
        if !type_accepts(&expected, &ty) {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected {expected}, got {ty}"),
                Some(node.range()),
            ));
            return false;
        }
    }
    true
}

/// Parses a unary partition operator (`parts`, `participants`): keyword immediately followed by
/// a parenthesised partition expression.
fn parse_partition_unary_operator(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(partition_node) = field!(recover, ctx, node, "partition") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(partition) = parse_expression(ctx, partition_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    if !partition_operands(ctx, node, &partition, None) {
        return Ok(None);
    }
    match node.kind() {
        "parts_expr" => Ok(Some(Expression::Parts(
            Metadata::new(),
            Moo::new(partition),
        ))),
        "participants_expr" => Ok(Some(Expression::Participants(
            Metadata::new(),
            Moo::new(partition),
        ))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected a partition operator, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Parses the two arguments of a binary partition operator (`together`, `apart`, `party`):
/// keyword immediately followed by a parenthesised, comma-separated argument pair. `party_expr`
/// uses an `element`/`partition` field pair; `together_expr`/`apart_expr` use `elements`/
/// `partition`.
fn parse_partition_binary_operator(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let first_field = if node.kind() == "party_expr" {
        "element"
    } else {
        "elements"
    };

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(first_node) = field!(recover, ctx, node, first_field) else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(first) = parse_expression(ctx, first_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    let Some(partition_node) = field!(recover, ctx, node, "partition") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(partition) = parse_expression(ctx, partition_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    if !partition_operands(ctx, node, &partition, Some(&first)) {
        return Ok(None);
    }
    match node.kind() {
        "together_expr" => Ok(Some(Expression::Together(
            Metadata::new(),
            Moo::new(first),
            Moo::new(partition),
        ))),
        "apart_expr" => Ok(Some(Expression::Apart(
            Metadata::new(),
            Moo::new(first),
            Moo::new(partition),
        ))),
        "party_expr" => Ok(Some(Expression::Party(
            Metadata::new(),
            Moo::new(first),
            Moo::new(partition),
        ))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected a partition operator, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Parse a function or sequence lookup, a relation membership test, or a wildcard projection.
fn parse_apply_expr(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(function_node) = field!(recover, ctx, node, "function") else {
        return Ok(None);
    };
    if let Some(def) = ctx.definition(function_node) {
        let Some(Argument::Value(value)) = def.apply(ctx, *node, false)? else {
            return Ok(None);
        };
        return Ok(checked_value(ctx, *node, value));
    }
    if node.child_by_field_name("argument").is_none() {
        ctx.record_error(RecoverableParseError::new(
            "Expected an argument".to_owned(),
            Some(node.range()),
        ));
        return Ok(None);
    }
    if let Some(named) = node
        .children_by_field_name("argument", &mut node.walk())
        .find(|n| n.kind() == "named_argument")
    {
        ctx.record_error(RecoverableParseError::new(
            "Named arguments require a parameterised letting".to_owned(),
            Some(named.range()),
        ));
        return Ok(None);
    }
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let parsed = (|ctx: &mut ParseContext| {
        if let Some(range) = node
            .children_by_field_name("argument", &mut node.walk())
            .find(|arg| arg.kind() == "int_range")
        {
            ctx.record_error(RecoverableParseError::new(
                "A range in an application requires an enumerated domain".to_owned(),
                Some(range.range()),
            ));
            return Ok(None);
        }
        let Some(function) = parse_expression(ctx, function_node)? else {
            return Ok(None);
        };

        if is_relation_application_target(&function)
            || ctx.template.is_some()
                && function
                    .try_return_type()
                    .is_none_or(|ty| ty == ReturnType::Unknown)
        {
            return parse_relation_application(ctx, node, function);
        }

        let mut cursor = node.walk();
        let mut arguments = Vec::new();
        for argument_node in node.children_by_field_name("argument", &mut cursor) {
            let Some(argument) = parse_expression(ctx, argument_node)? else {
                return Ok(None);
            };
            arguments.push(argument);
        }
        // Several function arguments form a tuple, while one remains a single argument.
        let argument = match <[Expression; 1]>::try_from(arguments) {
            Ok([argument]) => argument,
            Err(arguments) => Expression::AbstractLiteral(
                Metadata::new(),
                conjure_cp_core::ast::AbstractLiteral::Tuple(arguments),
            ),
        };

        Ok(checked_image(ctx, node, function, argument))
    })(ctx);

    ctx.typechecking_context = saved_context;
    parsed
}

/// A literal only shows the variant alternatives that occur in its keys
/// or rows. The argument can supply the rest of the type. Keep the usual
/// directional check for a declared function or relation.
fn accepts_argument(source: &Expression, expected: &ReturnType, actual: &ReturnType) -> bool {
    type_accepts(expected, actual)
        || (common_type(expected, actual).is_some()
            && source.with_value_lettings(|value| {
                matches!(
                    value,
                    Expression::AbstractLiteral(..)
                        | Expression::Atomic(_, Atom::Literal(Literal::AbstractLiteral(_)))
                        | Expression::Comprehension(..)
                )
            }) == Some(true))
}

/// Check the argument type for `f(x)`, `image(f,x)` and `imageSet(f,x)`.
/// Values outside the domain are partial applications, not type errors.
fn checked_image(
    ctx: &mut ParseContext,
    node: &Node,
    function: Expression,
    argument: Expression,
) -> Option<Expression> {
    let expected = match function.try_return_type() {
        Some(ReturnType::Function(key, _) | ReturnType::Permutation(key)) => *key,
        Some(ReturnType::Sequence(_)) => ReturnType::Int,
        None | Some(ReturnType::Unknown) => ReturnType::Unknown,
        Some(ty) => {
            ctx.record_error(RecoverableParseError::new(
                format!("Cannot apply a value of type {ty}"),
                Some(node.range()),
            ));
            return None;
        }
    };
    if let Some(actual) = argument.try_return_type()
        && !accepts_argument(&function, &expected, &actual)
    {
        ctx.record_error(RecoverableParseError::new(
            format!("Expected {expected} as an argument of {function}, got {actual}"),
            Some(node.range()),
        ));
        return None;
    }
    let image = if node.kind() == "image_set_expr" {
        Expression::ImageSet
    } else {
        Expression::Image
    };
    Some(image(
        Metadata::new(),
        Moo::new(function),
        Moo::new(argument),
    ))
}

/// Check arity and fields in source order for membership and wildcard projection.
fn parse_relation_application(
    ctx: &mut ParseContext,
    node: &Node,
    relation: Expression,
) -> Result<Option<Expression>, FatalParseError> {
    let fields = match relation.try_return_type() {
        // An untyped empty relation does not tell us its arity.
        Some(ReturnType::Relation(fields)) if fields != [ReturnType::Unknown] => Some(fields),
        _ => None,
    };
    let arguments: Vec<_> = node
        .children_by_field_name("argument", &mut node.walk())
        .collect();
    if let Some(fields) = &fields
        && fields.len() != arguments.len()
    {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Expected {} relation arguments, got {}",
                fields.len(),
                arguments.len()
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }
    let projection = arguments
        .iter()
        .any(|arg| &ctx.source_code[arg.byte_range()] == "_");
    let mut pattern = Vec::with_capacity(arguments.len());
    for (index, arg) in arguments.into_iter().enumerate() {
        if &ctx.source_code[arg.byte_range()] == "_" {
            pattern.push(None);
            continue;
        }
        let Some(value) = parse_expression(ctx, arg)? else {
            return Ok(None);
        };
        if let Some(expected) = fields.as_ref().map(|fields| &fields[index])
            && let Some(actual) = value.try_return_type()
            && !accepts_argument(&relation, expected, &actual)
        {
            let operation = if projection {
                "projection"
            } else {
                "membership"
            };
            ctx.record_error(RecoverableParseError::new(
                format!("Expected {expected} in relation {operation}, got {actual}"),
                Some(arg.range()),
            ));
            return Ok(None);
        }
        pattern.push(Some(value));
    }
    // For a polymorphic f(x), keep the separate arguments until we
    // know whether this denotes a lookup or a relation membership test.
    if projection
        || ctx.template.is_some()
            && relation
                .try_return_type()
                .is_none_or(|ty| ty == ReturnType::Unknown)
    {
        Ok(Some(Expression::RelationProj(
            Metadata::new(),
            Moo::new(relation),
            pattern,
        )))
    } else {
        let fields = pattern.into_iter().flatten().collect();
        let row = Expression::AbstractLiteral(Metadata::new(), AbstractLiteral::Tuple(fields));
        Ok(Some(Expression::In(
            Metadata::new(),
            Moo::new(row),
            Moo::new(relation),
        )))
    }
}

/// Literal elements and alternatives of a conditional have a common type.
/// Variants contribute their tags. Record fields are never dropped.
pub(super) fn common_type(a: &ReturnType, b: &ReturnType) -> Option<ReturnType> {
    a.clone().merge_literal_type(b.clone())
}

/// Check an annotated module argument using the same rules as a letting.
pub(super) fn accepts_parameter(expected: ReturnType, actual: ReturnType) -> bool {
    let mut types = conjure_cp_core::ast::letting::types::Types::default();
    let expected = types.known(expected);
    let actual = types.known(actual);
    types.mark_parameter(expected);
    types.argument(expected, actual)
}

/// Match an inferred type against an expected type, allowing untyped empty literals.
pub(super) fn type_accepts(expected: &ReturnType, actual: &ReturnType) -> bool {
    use ReturnType::{
        Function, MSet, Matrix, Partition, Permutation, Record, Relation, Sequence, Set, Tuple,
        Unknown, Variant,
    };
    if expected == actual {
        return true;
    }
    match (expected, actual) {
        (Unknown, _) | (_, Unknown) => true,
        (Matrix(x), Matrix(y))
        | (Sequence(x), Sequence(y))
        | (Set(x), Set(y))
        | (MSet(x), MSet(y))
        | (Partition(x), Partition(y))
        | (Permutation(x), Permutation(y)) => type_accepts(x, y),
        (Function(x, y), Function(a, b)) => type_accepts(x, a) && type_accepts(y, b),
        (Relation(xs), Relation(ys))
            if xs.is_empty() || ys.is_empty() || xs == &[Unknown] || ys == &[Unknown] =>
        {
            true
        }
        (Tuple(xs), Tuple(ys)) | (Relation(xs), Relation(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| type_accepts(x, y))
        }
        (Record(xs), Record(ys)) | (Variant(xs), Variant(ys)) => {
            (matches!(expected, Variant(_)) || xs.len() == ys.len())
                && ys.iter().all(|y| {
                    xs.iter()
                        .any(|x| x.name == y.name && type_accepts(&x.value, &y.value))
                })
        }
        _ => false,
    }
}

/// Identify relation lettings before enum resolution makes their domains available.
fn is_relation_application_target(expr: &Expression) -> bool {
    match expr {
        Expression::AbstractLiteral(_, AbstractLiteral::Relation(_))
        | Expression::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Relation(_))),
        ) => true,
        Expression::Atomic(_, Atom::Reference(reference)) => {
            matches!(expr.try_return_type(), Some(ReturnType::Relation(_)))
                || reference
                    .with_alias_body(is_relation_application_target)
                    .unwrap_or(false)
        }
        _ => matches!(expr.try_return_type(), Some(ReturnType::Relation(_))),
    }
}

/// Check both operands before constructing a mapping or permutation operation.
fn parse_function_binary_operator(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let (first_field, second_field) = if matches!(node.kind(), "inverse_expr" | "compose_expr") {
        ("left", "right")
    } else {
        ("function", "argument")
    };

    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(first_node) = field!(recover, ctx, node, first_field) else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(first) = parse_expression(ctx, first_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    let Some(second_node) = field!(recover, ctx, node, second_field) else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(second) = parse_expression(ctx, second_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    use ReturnType::{Function, Permutation, Sequence, Unknown};
    let lhs = first.try_return_type().unwrap_or(Unknown);
    let rhs = second.try_return_type().unwrap_or(Unknown);
    let compatible = |x, y| common_type(x, y).is_some();
    let error = match (node.kind(), &lhs, &rhs) {
        ("pre_image_expr", Function(_, value) | Sequence(value), arg)
            if !accepts_argument(&first, value, arg) =>
        {
            Some(format!(
                "preImage expects a value of type {value}, got {arg}"
            ))
        }
        ("pre_image_expr", Function(..) | Sequence(_) | Unknown, _) => None,
        ("pre_image_expr", _, _) => Some(format!(
            "preImage expects a function or sequence, got {lhs}"
        )),
        ("compose_expr" | "inverse_expr", Permutation(a), Permutation(b)) if compatible(a, b) => {
            None
        }
        ("compose_expr" | "inverse_expr", Unknown, Permutation(_) | Unknown)
        | ("compose_expr" | "inverse_expr", Permutation(_), Unknown) => None,
        ("compose_expr", _, _) => Some(format!(
            "compose expects compatible permutations, got {lhs} and {rhs}"
        )),
        ("inverse_expr", Function(a, b), Function(c, d))
            if compatible(a, d) && compatible(b, c) =>
        {
            None
        }
        ("inverse_expr", Unknown, Function(..)) | ("inverse_expr", Function(..), Unknown) => None,
        ("inverse_expr", _, _) => Some(format!(
            "inverse expects compatible permutations or functions with opposite key and value types, got {lhs} and {rhs}"
        )),
        _ => None,
    };
    if let Some(message) = error {
        ctx.record_error(RecoverableParseError::new(message, Some(node.range())));
        return Ok(None);
    }

    match node.kind() {
        "image_expr" | "image_set_expr" => Ok(checked_image(ctx, node, first, second)),
        "pre_image_expr" => Ok(Some(Expression::PreImage(
            Metadata::new(),
            Moo::new(first),
            Moo::new(second),
        ))),
        "inverse_expr" => Ok(Some(Expression::Inverse(
            Metadata::new(),
            Moo::new(first),
            Moo::new(second),
        ))),
        "compose_expr" => Ok(Some(Expression::Compose(
            Metadata::new(),
            Moo::new(first),
            Moo::new(second),
        ))),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Expected a function operator, got: {}", node.kind()),
                Some(node.range()),
            ));
            Ok(None)
        }
    }
}

/// Keep the restriction as a domain throughout rewriting.
fn parse_restrict_expr(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let saved_context = ctx.typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;

    let Some(function_node) = field!(recover, ctx, node, "function") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(function) = parse_expression(ctx, function_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    let Some(domain_node) = field!(recover, ctx, node, "domain") else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };
    let Some(domain_expr) = parse_domain(ctx, domain_node)? else {
        ctx.typechecking_context = saved_context;
        return Ok(None);
    };

    ctx.typechecking_context = saved_context;

    if let Some(ty) = function.try_return_type()
        && ty != ReturnType::Unknown
        && !matches!(&ty, ReturnType::Function(key,_) if accepts_argument(&function,key,&domain_expr.return_type()))
    {
        ctx.record_error(RecoverableParseError::new(
            format!("Cannot restrict {ty} to {domain_expr}"),
            Some(node.range()),
        ));
        return Ok(None);
    }
    Ok(Some(Expression::Restrict(
        Metadata::new(),
        Moo::new(function),
        domain_expr,
    )))
}

/// Check each projection against the type of its subject before constructing an index.
fn parse_index_or_slice(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    // An aggregate constrains the projected elements. Its input can still
    // have whole rows before the selectors remove the other axes.
    let saved_context = ctx.typechecking_context;
    let saved_inner_context = ctx.inner_typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let collection = parse_atom(ctx, &field!(node, "collection"));
    ctx.typechecking_context = saved_context;
    ctx.inner_typechecking_context = saved_inner_context;
    let Some(mut collection) = collection? else {
        return Ok(None);
    };

    let selection = node.child_by_field_name("selection");
    let indices_field = if let Some(field) = selection {
        field
    } else {
        field!(node, "indices")
    };
    let mut idx_nodes = match selection {
        Some(field) => VecDeque::from([field]),
        None => named_children(&indices_field).collect::<VecDeque<_>>(),
    };

    // A label on a polymorphic formal is checked against the actual
    // fields by the instantiated signature.
    let ty = collection.return_type();
    let label = ctx.template.is_some()
        && ty == ReturnType::Unknown
        && (selection.is_some()
            || idx_nodes.front().is_some_and(|n| {
                n.child_by_field_name("variable").is_some()
                    && !ctx.is_declared(&Name::user(&ctx.source_code[n.byte_range()]))
            }));
    if label || matches!(ty, ReturnType::Record(_) | ReturnType::Variant(_)) {
        let idx = idx_nodes
            .pop_front()
            .ok_or(FatalParseError::internal_error(
                "Expected at least one indexing expression".into(),
                Some(indices_field.range()),
            ))?;
        let raw = ctx.source_code[idx.byte_range()].trim();
        let name = Name::user(raw.strip_prefix('.').unwrap_or(raw));
        let mut meta = Metadata::new();
        if let ReturnType::Record(ents) | ReturnType::Variant(ents) = &ty {
            // A known but inactive alternative still has a payload type.
            let field = ents.iter().find(|e| e.name == name).or_else(|| {
                ctx.member(&name)
                    .filter(|m| m.is_variant() && matches!(ty, ReturnType::Variant(_)))
                    .map(|m| m.field())
            });
            if let Some(field) = field {
                if matches!(ty, ReturnType::Variant(_)) {
                    meta.etype = Some(Moo::new(field.value.clone()));
                }
            } else {
                ctx.record_error(RecoverableParseError::new(
                    format!("Unknown field '{name}' in {collection}"),
                    Some(idx.range()),
                ));
                return Ok(None);
            }
        }
        collection = Expression::RecordField(meta, Moo::new(collection), name);

        // If there are no more indices, return the record field directly
        if idx_nodes.is_empty() {
            return Ok(typecheck_result(
                ctx,
                node,
                collection,
                saved_context,
                saved_inner_context,
            ));
        }
    }

    if let Some(field) = selection {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Expected a record or variant before `{}`, got {}",
                &ctx.source_code[field.byte_range()],
                collection.return_type()
            ),
            Some(field.range()),
        ));
        return Ok(None);
    }
    if saved_context == TypecheckingContext::Set {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: set\n\tGot: index or slice",
                ctx.source_code[node.byte_range()].trim()
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }

    // Parse the rest of the indices as normal
    let mut indices = Vec::new();
    for idx_node in &idx_nodes {
        let Some(selector) = parse_index(ctx, idx_node)? else {
            return Ok(None);
        };
        indices.push(selector);
    }

    let is_slice = indices.iter().any(|idx| idx.index().is_none());
    if let Some(error) = index_error(&collection, &indices, &idx_nodes, node, &indices_field) {
        ctx.record_error(error);
        return Ok(None);
    }

    let expression = if is_slice {
        // It's a slice
        Expression::UnsafeSlice(Metadata::new(), Moo::new(collection), indices)
    } else {
        // It's an index
        let idx_exprs: Vec<Expression> = indices
            .into_iter()
            .map(|idx| match idx {
                SliceIndex::At(value) => value,
                SliceIndex::Range(..) => conjure_cp_core::bug!("ranges produce a slice"),
            })
            .collect();
        Expression::UnsafeIndex(Metadata::new(), Moo::new(collection), idx_exprs)
    };

    Ok(typecheck_result(
        ctx,
        node,
        expression,
        saved_context,
        saved_inner_context,
    ))
}

/// Inspect the index types recorded in a declaration or a checked call.
/// No bound needs a value to decide whether an index is Boolean or integer.
pub(super) fn domain_axis_types(domain: &conjure_cp_core::ast::Domain) -> Option<Vec<ReturnType>> {
    use conjure_cp_core::ast::UnresolvedDomain as D;
    match domain.as_unresolved() {
        Some(D::LettingApplication(call)) => Some(call.result_axes.clone()),
        Some(D::Reference(r)) => domain_axis_types(r.ptr().as_domain_letting()?.as_ref()),
        _ => domain
            .as_matrix()
            .map(|(_, axes)| axes.iter().map(|d| d.return_type()).collect()),
    }
}

/// The axes of a matrix may be known before its bounds or elements.
pub(super) fn matrix_axis_types(collection: &Expression) -> Option<Vec<ReturnType>> {
    collection
        .with_value_lettings(|body| {
            if !body.depends_on_application() {
                if let Expression::TypeAnnotation(_, value, domain) = body
                    && value.is_empty_matrix_literal()
                {
                    return domain_axis_types(domain);
                }
                return domain_axis_types(collection.domain_of()?.as_ref());
            }
            match body {
                Expression::LettingApplication(_, call) => Some(call.result_axes.clone()),
                Expression::TypeAnnotation(_, _, d) | Expression::DomainAnnotation(_, _, d) => {
                    domain_axis_types(d)
                }
                Expression::Atomic(_, Atom::Reference(r)) => match &*r.ptr().kind() {
                    DeclarationKind::Find(var) | DeclarationKind::FindAuxiliary(var) => {
                        domain_axis_types(&var.domain)
                    }
                    DeclarationKind::Given(domain) => domain_axis_types(domain),
                    DeclarationKind::Quantified(q) => domain_axis_types(q.domain()),
                    _ => None,
                },
                Expression::AbstractLiteral(_, AbstractLiteral::Matrix(items, axis)) => {
                    let mut axes = vec![axis.return_type()];
                    if let Some(row) = items.first()
                        && matches!(row.try_return_type(), Some(ReturnType::Matrix(_)))
                    {
                        axes.extend(matrix_axis_types(row)?);
                    }
                    Some(axes)
                }
                _ => None,
            }
        })
        .flatten()
}

/// A tuple index selects the type to check next. A matrix consumes all its axes at once.
fn index_error(
    collection: &Expression,
    indices: &[SliceIndex],
    nodes: &VecDeque<Node>,
    node: &Node,
    indices_field: &Node,
) -> Option<RecoverableParseError> {
    let ty = collection.return_type();
    let mut subject = &ty;
    for (offset, (index, idx_node)) in indices.iter().zip(nodes).enumerate() {
        let range = Some(idx_node.range());
        match subject {
            ReturnType::Matrix(_) => {
                if offset != 0 {
                    // Recovering axis labels through a tuple projection requires its domain.
                    break;
                }
                let axes = matrix_axis_types(collection);
                // A generated row can have a symbolic width. Its nested
                // matrix type still gives a lower bound on the rank.
                let mut depth = 0;
                let mut inner = subject;
                while let ReturnType::Matrix(element) = inner {
                    depth += 1;
                    inner = element;
                }
                let rank = axes.as_ref().map_or(depth, Vec::len);
                if rank != indices.len() && (axes.is_some() || rank > indices.len()) {
                    let operation = if indices.iter().any(|idx| idx.index().is_none()) {
                        "slice"
                    } else {
                        "index"
                    };
                    return Some(RecoverableParseError::new(
                        format!(
                            "Invalid matrix {operation}: expected {} indices (one per dimension), but got {}",
                            rank,
                            indices.len()
                        ),
                        Some(indices_field.range()),
                    ));
                }
                let Some(axes) = axes else { break };
                for ((expected, index), node) in axes.into_iter().zip(indices).zip(nodes) {
                    if index.is_limited() && !type_accepts(&ReturnType::Int, &expected) {
                        return Some(RecoverableParseError::new(
                            format!("Expected an integer axis for a bounded slice, got {expected}"),
                            Some(node.range()),
                        ));
                    }
                    if let Some(actual) = index.index().and_then(Expression::try_return_type)
                        && !type_accepts(&expected, &actual)
                    {
                        return Some(RecoverableParseError::new(
                            format!("Expected {expected} as a matrix index, got {actual}"),
                            Some(node.range()),
                        ));
                    }
                }
                break;
            }
            ReturnType::Tuple(fields) => {
                if index.index().is_none() {
                    return Some(RecoverableParseError::new(
                        "Cannot slice a tuple".into(),
                        range,
                    ));
                }
                if let Some(actual) = index.index().and_then(Expression::try_return_type)
                    && !type_accepts(&ReturnType::Int, &actual)
                {
                    return Some(RecoverableParseError::new(
                        format!("Expected int as a tuple index, got {actual}"),
                        range,
                    ));
                }
                let SliceIndex::At(Expression::Atomic(_, Atom::Literal(Literal::Int(index)))) =
                    index
                else {
                    break;
                };
                let Some(field) = index
                    .checked_sub(1)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| fields.get(i))
                else {
                    return Some(RecoverableParseError::new(
                        format!(
                            "Tuple index {index} is out of bounds; valid indices are 1..{}",
                            fields.len()
                        ),
                        range,
                    ));
                };
                subject = field;
            }
            ReturnType::Unknown => break,
            _ => {
                return Some(RecoverableParseError::new(
                    format!("Cannot index a value of type {subject}"),
                    if offset == 0 {
                        Some(node.range())
                    } else {
                        range
                    },
                ));
            }
        }
    }
    None
}

/// Checks the scalar or element type expected by the enclosing expression.
pub(super) fn typecheck_result(
    ctx: &mut ParseContext,
    node: &Node,
    expression: Expression,
    context: TypecheckingContext,
    inner_context: TypecheckingContext,
) -> Option<Expression> {
    let return_type = expression.return_type();
    let mismatch = if let Some(expected) = expected_scalar_type(context)
        && return_type != expected
        && return_type != ReturnType::Unknown
    {
        Some((expected, return_type))
    } else if let Some(expected) = expected_scalar_type(inner_context)
        && let Some(element_type) = return_type.elem_type()
        && element_type != expected
        && element_type != ReturnType::Unknown
    {
        Some((expected, element_type))
    } else {
        None
    };

    if let Some((expected, actual)) = mismatch {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: {expected}\n\tGot: {actual}",
                ctx.source_code[node.start_byte()..node.end_byte()].trim()
            ),
            Some(node.range()),
        ));
        None
    } else {
        Some(expression)
    }
}

fn expected_scalar_type(context: TypecheckingContext) -> Option<ReturnType> {
    match context {
        TypecheckingContext::Boolean => Some(ReturnType::Bool),
        TypecheckingContext::Arithmetic => Some(ReturnType::Int),
        _ => None,
    }
}

/// Parse a scalar coordinate or a retained axis with optional inclusive bounds.
fn parse_index(ctx: &mut ParseContext, node: &Node) -> Result<Option<SliceIndex>, FatalParseError> {
    let outer = ctx.typechecking_context;
    let inner = ctx.inner_typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let result = if node.kind() == "int_range" {
        let mut bounds = [None, None];
        for (field, value) in ["lower", "upper"].into_iter().zip(&mut bounds) {
            if let Some(child) = node.child_by_field_name(field) {
                let Some(expr) = parse_expression(ctx, child)? else {
                    continue;
                };
                if !type_accepts(&ReturnType::Int, &expr.return_type()) {
                    ctx.record_error(RecoverableParseError::new(
                        format!(
                            "Expected an integer slice bound, got {}",
                            expr.return_type()
                        ),
                        Some(child.range()),
                    ));
                } else if expr.category_of() == Category::Decision {
                    ctx.record_error(RecoverableParseError::new(
                        "Slice bounds depending on decision variables are not supported".into(),
                        Some(child.range()),
                    ));
                }
                *value = Some(Moo::new(expr));
            }
        }
        let [lower, upper] = bounds;
        Some(SliceIndex::Range(lower, upper))
    } else {
        parse_expression(ctx, *node)?.map(SliceIndex::At)
    };
    ctx.typechecking_context = outer;
    ctx.inner_typechecking_context = inner;
    Ok(result)
}

/// Resolve an identifier before suggesting a replacement for a retired operator.
fn parse_variable(ctx: &mut ParseContext, node: &Node) -> Result<Option<Atom>, FatalParseError> {
    let raw_name = &ctx.source_code[node.start_byte()..node.end_byte()];

    let name = Name::user(raw_name.trim());
    if ctx.symbols.is_some() {
        let lookup_result = ctx.declaration(*node);

        if let Some(decl) = lookup_result {
            let symbol_kind = match &decl.kind().clone() as &DeclarationKind {
                DeclarationKind::Find(_) | DeclarationKind::FindAuxiliary(_) => SymbolKind::FindVar,
                DeclarationKind::Given(_) => SymbolKind::GivenVar,
                DeclarationKind::ValueLetting(_, _) => SymbolKind::LettingVar,
                DeclarationKind::TemporaryValueLetting(_) => SymbolKind::LettingVar,
                DeclarationKind::DomainLetting(_) => SymbolKind::LettingVar,
                DeclarationKind::Quantified(..) => SymbolKind::FindVar,
                DeclarationKind::QuantifiedExpr(..) => SymbolKind::FindVar,
                DeclarationKind::EnumeratedType(_) | DeclarationKind::UnnamedType(_) => {
                    ctx.record_error(RecoverableParseError::new(
                        format!("The identifier '{name}' is a type, not a value"),
                        Some(node.range()),
                    ));
                    return Ok(None);
                }
                _ => SymbolKind::LettingVar,
            };

            let variable = Expression::from(conjure_cp_core::ast::Reference::new(decl.clone()));
            let hover = HoverInfo {
                description: format!("Variable: {name}"),
                doc_key: None,
                kind: Some(symbol_kind),
                ty: if variable.depends_on_application() {
                    variable.try_return_type().map(|ty| ty.to_string())
                } else {
                    decl.domain().map(|d| d.to_string())
                },
                decl_span: ctx.lookup_decl_span(&name),
            };
            span_with_hover(node, ctx.source_code, ctx.source_map, hover);

            // Type check the variable against the expected context
            if let Some(error_msg) =
                typecheck_variable(&variable, ctx.typechecking_context, raw_name)
            {
                ctx.record_error(RecoverableParseError::new(error_msg, Some(node.range())));
                return Ok(None);
            }

            Ok(Some(Atom::Reference(conjure_cp_core::ast::Reference::new(
                decl,
            ))))
        } else {
            let prefix = &ctx.source_code[..node.start_byte()];
            let message = if let Some(replacement) = replacement_for(raw_name)
                && let Some(parent) = node.parent()
                && parent.kind() == "apply_expr"
                && parent.child_by_field_name("function").as_ref() == Some(node)
            {
                format!("Use '{replacement}' instead of '{raw_name}' in Essence.")
            } else if raw_name == "lex"
                && let Some(op) = ["<=", ">=", "<", ">"]
                    .into_iter()
                    .find(|op| prefix.ends_with(op))
            {
                format!("Use '{op}' instead of '{op}lex' to compare matrices in Essence.")
            } else {
                format!("The identifier '{raw_name}' is not defined")
            };
            ctx.record_error(RecoverableParseError::new(message, Some(node.range())));
            Ok(None)
        }
    } else {
        ctx.record_error(RecoverableParseError::new(
            format!("Symbol table missing when parsing variable '{raw_name}'"),
            Some(node.range()),
        ));
        Ok(None)
    }
}

/// Type check a variable declaration against the expected expression context.
/// Returns an error message if the variable type doesn't match the context.
fn typecheck_variable(
    variable: &Expression,
    context: TypecheckingContext,
    raw_name: &str,
) -> Option<String> {
    if context == TypecheckingContext::Unknown {
        return None;
    }
    let actual = match variable.try_return_type()? {
        ReturnType::Unknown => return None,
        ReturnType::Variant(_) => "variant",
        ReturnType::EnumeratedType(_) => "enum",
        ReturnType::UnnamedType(_) => "unnamed",
        ty => TypecheckingContext::from_type(ty).expected(),
    };

    if context.accepts(actual) {
        return None;
    }

    // Otherwise, report the type mismatch
    Some(format!(
        "Type error: {}\n\tExpected: {}\n\tGot: {}",
        raw_name,
        context.expected(),
        actual
    ))
}

fn parse_constant(ctx: &mut ParseContext, node: &Node) -> Result<Option<Literal>, FatalParseError> {
    let Some(inner) = named_child!(recover, ctx, node) else {
        return Ok(None);
    };
    let raw_value = &ctx.source_code[inner.start_byte()..inner.end_byte()];
    let lit = match inner.kind() {
        "integer" => {
            let Some(value) = parse_int(ctx, &inner) else {
                return Ok(None);
            };
            Literal::Int(value)
        }
        "TRUE" => {
            let hover = HoverInfo {
                description: format!("Boolean constant: {raw_value}"),
                doc_key: None,
                kind: None,
                ty: None,
                decl_span: None,
            };
            span_with_hover(&inner, ctx.source_code, ctx.source_map, hover);
            Literal::Bool(true)
        }
        "FALSE" => {
            let hover = HoverInfo {
                description: format!("Boolean constant: {raw_value}"),
                doc_key: None,
                kind: None,
                ty: None,
                decl_span: None,
            };
            span_with_hover(&inner, ctx.source_code, ctx.source_map, hover);
            Literal::Bool(false)
        }
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!(
                    "'{}' (kind: '{}') is not a valid constant",
                    raw_value,
                    inner.kind()
                ),
                Some(inner.range()),
            ));
            return Ok(None);
        }
    };

    // Type check the constant against the expected context
    if ctx.typechecking_context != TypecheckingContext::Unknown {
        let actual = match &lit {
            Literal::Bool(_) => "bool",
            Literal::Int(_) => "int",
            Literal::EnumVariant(_) => "enum",
            Literal::Unnamed(_) => "unnamed",
            Literal::AbstractLiteral(_) => return Ok(None), // Abstract literals aren't type-checked here
        };

        if !ctx.typechecking_context.accepts(actual) {
            ctx.record_error(RecoverableParseError::new(
                format!(
                    "Type error: {}\n\tExpected: {}\n\tGot: {}",
                    raw_value,
                    ctx.typechecking_context.expected(),
                    actual
                ),
                Some(node.range()),
            ));
            return Ok(None);
        }
    }
    Ok(Some(lit))
}

pub(crate) fn parse_int(ctx: &mut ParseContext, node: &Node) -> Option<i32> {
    let raw_value = &ctx.source_code[node.start_byte()..node.end_byte()];
    if let Ok(v) = raw_value.parse::<i32>() {
        Some(v)
    } else {
        ctx.record_error(RecoverableParseError::new(
            "Expected an integer here".to_string(),
            Some(node.range()),
        ));
        None
    }
}

/// Parses `catchUndefined(expression, default)`.
fn parse_catch_undefined_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let Some(expression_node) = field!(recover, ctx, node, "expression") else {
        return Ok(None);
    };
    let Some(default_node) = field!(recover, ctx, node, "default") else {
        return Ok(None);
    };

    let mut operand = |node| {
        let mut operand_ctx = ctx.with_new_symbols(ctx.symbols.clone());
        operand_ctx.typechecking_context = TypecheckingContext::Unknown;
        operand_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        parse_expression(&mut operand_ctx, node)
    };
    let Some(expression) = operand(expression_node)? else {
        return Ok(None);
    };
    let Some(default) = operand(default_node)? else {
        return Ok(None);
    };

    if let Some(expected @ (ReturnType::Int | ReturnType::Bool)) = expression.try_return_type()
        && let Some(actual) = default.try_return_type()
        && actual != ReturnType::Unknown
        && actual != expected
    {
        ctx.record_error(RecoverableParseError::new(
            format!("Expected a {expected} default, got {actual}"),
            Some(default_node.range()),
        ));
        return Ok(None);
    }
    Ok(typecheck_result(
        ctx,
        node,
        Expression::CatchUndefined(Metadata::new(), Moo::new(expression), Moo::new(default)),
        ctx.typechecking_context,
        ctx.inner_typechecking_context,
    ))
}
