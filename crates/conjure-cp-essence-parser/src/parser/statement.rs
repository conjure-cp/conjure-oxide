use std::collections::BTreeMap;

use conjure_cp_core::ast::{DeclarationPtr, DomainPtr, Expression, Model, Name};
use tree_sitter::Node;

use crate::{
    FatalParseError, ParseContext,
    diagnostics::diagnostics_api::SymbolKind,
    domain::parse_domain,
    errors::ParseError,
    expression::parse_expression,
    parser::{parse_ident, parse_name},
    util::{collect, field, map_children_by_field, map_named_children, named_children},
};

#[derive(Debug, Clone)]
pub enum Statement {
    Language(String),
    Letting(Vec<NamesValuePair<LettingDeclarationValue>>),
    Given(Vec<NamesValuePair<VariableDeclarationDomain>>),
    Where(Vec<Expression>),
    SuchThat(Vec<Expression>),
    Find(FindKind, Vec<NamesValuePair<VariableDeclarationDomain>>),
    Objective(),
    Dominance(),
}

#[derive(Debug, Clone)]
pub enum FindKind {
    Find,
    FindAux,
}

#[derive(Debug, Clone)]
pub struct NamesValuePair<T> {
    pub idents: Vec<Name>,
    pub value: T,
}

#[derive(Debug, Clone)]
pub enum VariableDeclarationDomain {
    Domain(DomainPtr),
    Enum,
}

#[derive(Debug, Clone)]
pub enum LettingDeclarationValue {
    Expr(Expression),
    Domain(DomainPtr),
    Enum { variants: Vec<Name> },
    Unnamed { size: Expression },
}

pub fn parse_program(ctx: &mut ParseContext, node: &Node) -> Result<Vec<Statement>, ParseError> {
    map_named_children(node, |n| parse_statement(ctx, &n))
}

pub fn parse_statement(ctx: &mut ParseContext, node: &Node) -> Result<Statement, ParseError> {
    let stmt = match node.kind() {
        "language_statement" => {
            let lang = field(node, "language").map(|n| parse_ident(ctx, &n))?;
            Statement::Language(lang)
        }
        "find_statement" => {
            let kw = field(node, "find_keyword").map(|n| parse_ident(ctx, &n));
            let kind = kw.map(|kw| match kw.as_ref() {
                "find" => FindKind::Find,
                "findAux" => FindKind::FindAux,
                _ => unreachable!(),
            });
            let decls = map_named_children(node, |n| parse_variable_declaration(ctx, &n));

            Statement::Find(kind?, decls?)
        }
        "given_statement" => {
            let decls = map_named_children(node, |n| parse_variable_declaration(ctx, &n))?;
            Statement::Given(decls)
        }
        "such_that_statement" => {
            let constraints = map_named_children(node, |n| parse_expression(ctx, &n))?;
            Statement::SuchThat(constraints)
        }
        "where_statement" => {
            let constraints = map_named_children(node, |n| parse_expression(ctx, &n))?;
            Statement::Where(constraints)
        }
        "letting_statement" => {
            let decls = map_named_children(node, |n| parse_letting_declaration(ctx, &n))?;
            Statement::Letting(decls)
        }
        "objective_statement" => {
            let dir = field(node, "direction").map(|n| match parse_ident(ctx, &n).as_ref() {
                "minimising" => todo!(),
                "maximising" => todo!(),
                _ => unreachable!(),
            });
            todo!()
        }
        "dominance_relation" => {
            todo!()
        }
        _ => unreachable!(),
    };
    Ok(stmt)
}

fn parse_variable_declaration(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<NamesValuePair<VariableDeclarationDomain>, ParseError> {
    let idents = map_children_by_field(node, "variables", |v| Ok(parse_name(ctx, &v)));

    let domain = if let Some(domain_node) = node.child_by_field_name("domain") {
        VariableDeclarationDomain::Domain(parse_domain(ctx, &domain_node)?)
    } else if node.child_by_field_name("enum").is_some() {
        VariableDeclarationDomain::Enum
    } else {
        todo!();
        return Err(ParseError);
    };

    Ok(NamesValuePair {
        idents: idents?,
        value: domain,
    })
}

fn parse_letting_declaration(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<NamesValuePair<LettingDeclarationValue>, ParseError> {
    let idents = map_children_by_field(node, "variables", |v| Ok(parse_name(ctx, &v)));

    let value = if let Some(expr_node) = node.child_by_field_name("expression") {
        LettingDeclarationValue::Expr(parse_expression(ctx, &expr_node)?)
    } else if let Some(domain_node) = node.child_by_field_name("domain") {
        LettingDeclarationValue::Domain(parse_domain(ctx, &domain_node)?)
    } else if let Some(variants_node) = node.child_by_field_name("enum") {
        let variants = map_named_children(&variants_node, |v| Ok(parse_name(ctx, &v)))?;
        LettingDeclarationValue::Enum { variants }
    } else if let Some(size_node) = node.child_by_field_name("unnamed") {
        LettingDeclarationValue::Unnamed {
            size: parse_expression(ctx, &size_node)?,
        }
    } else {
        return Err(ParseError);
    };

    Ok(NamesValuePair {
        idents: idents?,
        value,
    })
}
