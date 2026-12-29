use crate::errors::{FatalParseError, RecoverableParseError};
use crate::expression::parse_expression;
use crate::field;
use crate::parser::ParseContext;
use crate::util::{TypecheckingContext, named_children};
use conjure_cp_core::ast::{
    Expression, Metadata, Moo, Objective, OptimiseDirection, ReturnType, Typeable,
};
use conjure_cp_core::objective::pareto_constraints;
use tree_sitter::Node;
use uniplate::Uniplate;

/// Parse a dominance relation in its own expression context.
pub fn parse_dominance_relation(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    if ctx.root.kind() == "dominance_relation" {
        ctx.record_error(RecoverableParseError::new(
            "Nested dominance relations are not allowed".to_string(),
            Some(node.range()),
        ));
        return Ok(None);
    }

    let Some(inner_node) = field!(recover, ctx, node, "expression") else {
        return Ok(None);
    };

    // Create a nested context so downstream parsing knows it is inside a dominance relation.
    let mut inner_ctx = ctx.with_new_symbols(ctx.symbols.clone());
    inner_ctx.root = node;
    inner_ctx.typechecking_context = TypecheckingContext::Unknown;
    inner_ctx.inner_typechecking_context = TypecheckingContext::Unknown;

    let Some(inner) = parse_expression(&mut inner_ctx, inner_node)? else {
        return Ok(None);
    };

    Ok(Some(Expression::DominanceRelation(
        Metadata::new(),
        Moo::new(inner),
    )))
}

pub fn parse_pareto_expression(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    if ctx.root.kind() != "dominance_relation" {
        ctx.record_error(RecoverableParseError::new(
            "pareto(...) only allowed inside dominance relations".to_string(),
            Some(node.range()),
        ));
        return Ok(None);
    }

    let mut objectives = Vec::new();
    let components = field!(node, "components");

    if components.kind() != "pareto_items" {
        return Err(FatalParseError::internal_error(
            format!("Unexpected pareto component list: '{}'", components.kind()),
            Some(components.range()),
        ));
    }

    for item_node in named_children(&components) {
        let direction_node = field!(item_node, "direction");
        let direction_str =
            &ctx.source_code[direction_node.start_byte()..direction_node.end_byte()];
        let direction = match direction_str {
            "minimising" => OptimiseDirection::Minimising,
            "maximising" => OptimiseDirection::Maximising,
            _ => {
                return Err(FatalParseError::internal_error(
                    format!("Unexpected pareto direction: '{direction_str}'"),
                    Some(direction_node.range()),
                ));
            }
        };

        let component_node = field!(item_node, "expression");
        let Some(component_expr) = parse_pareto_component(ctx, &component_node)? else {
            return Ok(None);
        };
        if !check_component(ctx, &component_node, &component_expr) {
            return Ok(None);
        }
        objectives.push(Objective {
            direction,
            expression: component_expr,
        });
    }

    // Lifting decisions to the previous solution requires knowing which
    // actual arguments and captured names the definition uses.
    if objectives
        .iter()
        .any(|o| o.expression.depends_on_application())
    {
        Ok(Some(Expression::Pareto(Metadata::new(), objectives)))
    } else {
        Ok(Some(pareto_constraints(objectives)))
    }
}

fn parse_pareto_component(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let saved_context = ctx.typechecking_context;
    let saved_inner_context = ctx.inner_typechecking_context;
    ctx.typechecking_context = TypecheckingContext::Unknown;
    ctx.inner_typechecking_context = TypecheckingContext::Unknown;

    let parsed = parse_expression(ctx, *node);

    ctx.typechecking_context = saved_context;
    ctx.inner_typechecking_context = saved_inner_context;
    parsed
}

fn contains_from_solution(component: &Expression) -> bool {
    component.universe().iter().any(|expr| {
        match expr {
        Expression::FromSolution(..) => true,
        Expression::LettingApplication(_, call) => {
            call.function.ptr().as_parameterised_letting().is_some_and(|d| d.requires_dominance) || call.arguments.iter().any(|arg| {
                matches!(arg, super::parameterised::Argument::Value(e) if contains_from_solution(e))
            })
        }
        _ => false,
    }
    })
}

fn check_component(ctx: &mut ParseContext, node: &Node, component: &Expression) -> bool {
    if contains_from_solution(component) {
        ctx.record_error(RecoverableParseError::new(
            "pareto(...) components cannot contain fromSolution(...) explicitly".to_string(),
            Some(node.range()),
        ));
        return false;
    }
    let found = component.return_type();
    if !matches!(found, ReturnType::Int | ReturnType::Bool) {
        ctx.record_error(RecoverableParseError::new(
            format!("pareto(...) only supports int or bool components, found '{found}'"),
            Some(node.range()),
        ));
        return false;
    }
    true
}
