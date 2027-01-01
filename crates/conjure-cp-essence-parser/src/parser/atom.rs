use crate::RecoverableParseError;
use crate::errors::ParseError;
use crate::parser::ParseContext;

use conjure_cp_core::ast::Literal;

use tree_sitter::Node;

pub fn parse_constant(ctx: &mut ParseContext, node: &Node) -> Result<Literal, ParseError> {
    let inner = node.named_child(0).ok_or(ParseError)?;
    let lit = match inner.kind() {
        "integer" => Literal::Int(parse_int(ctx, &inner)?),
        "true" => Literal::Bool(true),
        "false" => Literal::Bool(false),
        _ => unreachable!(),
    };
    Ok(lit)
}

pub(crate) fn parse_int(ctx: &mut ParseContext, node: &Node) -> Result<i32, ParseError> {
    dbg!(ctx.source_code, node.start_byte(), node.end_byte());
    let raw_value = &ctx.source_code[node.start_byte()..node.end_byte()];
    raw_value.parse::<i32>().map_err(|_| {
        ctx.record_error(RecoverableParseError::custom(todo!(), Some(node.range())));
        ParseError
    })
}
