use crate::errors::FatalParseError;
use crate::named_child;
use crate::parser::ParseContext;

use conjure_cp_core::ast::Literal;

use conjure_cp_core::error::Error;
use tree_sitter::Node;

pub fn parse_constant(ctx: &mut ParseContext, node: &Node) -> Result<Literal, FatalParseError> {
    let inner = named_child!(node);
    let lit = match inner.kind() {
        "integer" => Literal::Int(parse_int(ctx, &inner)?),
        "true" => Literal::Bool(true),
        "false" => Literal::Bool(false),
        _ => unreachable!(),
    };
    Ok(lit)
}

pub(crate) fn parse_int(ctx: &mut ParseContext, node: &Node) -> Result<i32, FatalParseError> {
    dbg!(ctx.source_code, node.start_byte(), node.end_byte());
    let raw_value = &ctx.source_code[node.start_byte()..node.end_byte()];
    raw_value
        .parse::<i32>()
        .map_err(|_| FatalParseError::Other(Error::Parse(raw_value.to_owned())))
}
