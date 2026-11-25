use std::collections::HashSet;

use super::atom::parse_int;
use super::util::named_children;
use super::util::named_children;
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::FatalParseError;
use crate::errors::FatalParseError;
use crate::expression::parse_expression;
use crate::parser::ParseContext;
use crate::util::TypecheckingContext;
use crate::util::TypecheckingContext;
use crate::{RecoverableParseError, child};
use crate::{RecoverableParseError, child};
use crate::{errors::FatalParseError, parser::parse_ident};
use conjure_cp_core::ast::Typeable;
use conjure_cp_core::ast::{
    Atom, BinaryAttr, DeclarationPtr, Domain, DomainPtr, EnumVariantVal, Expression, Field,
    FuncAttr, IntVal, JectivityAttr, Literal, MSetAttr, Moo, Name, PartialityAttr, PartitionAttr,
    PermutationAttr, Range, Reference, RelAttr, SequenceAttr, SetAttr,
};
use tree_sitter::Node;

use crate::field;

fn parse_intval(ctx: &mut ParseContext<'_>, node: Node<'_>) -> Result<IntVal, FatalParseError> {
    Ok(IntVal::Expr(Moo::new(parse_expression(ctx, node)?)))
}

/// Parse an Essence variable domain into its Conjure AST representation.
pub fn parse_domain(ctx: &mut ParseContext, node: Node) -> Result<DomainPtr, FatalParseError> {
    let domain = match node.kind() {
        "bool_domain" => Domain::bool(),
        "int_domain" => {
            let ranges = node
                .child_by_field_name("ranges")
                .map(|n| parse_ranges(ctx, n))
                .transpose()?
                .unwrap_or_default();

            Domain::int(ranges)
        }
        "tuple_domain" => {
            let domains = node
                .named_children(&mut node.walk())
                .map(|n| parse_domain(ctx, n))
                .collect::<Result<_, FatalParseError>>()?;

            Domain::tuple(domains)
        }
        "matrix_domain" => {
            let index_domains = node
                .children_by_field_name("index_domain_list", &mut node.walk())
                .map(|n| parse_domain(ctx, n))
                .collect::<Result<_, FatalParseError>>()?;

            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;

            Domain::matrix(value_domain, index_domains)
        }
        #[rustfmt::skip]
        "set_domain" => {
            let mut size = Range::Unbounded;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match dbg!(attr_name.as_ref()) {
                    "size" => { size = set_range_attr(size, ctx, value, RangeValue::Exact)?; }
                    "minSize" => { size = set_range_attr(size, ctx, value, RangeValue::Min)?; }
                    "maxSize" => { size = set_range_attr(size, ctx, value, RangeValue::Max)?; }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                };
            }

            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;

            let attrs = SetAttr {
                size,
                representation,
            };
            Domain::set(attrs, value_domain)
        }
        #[rustfmt::skip]
        "mset_domain" => {
            let mut size = Range::Unbounded;
            let mut occur = Range::Unbounded;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "size" => { size = set_range_attr(size, ctx, value, RangeValue::Exact)?; }
                    "minSize" => { size = set_range_attr(size, ctx, value, RangeValue::Min)?; }
                    "maxSize" => { size = set_range_attr(size, ctx, value, RangeValue::Max)?; }
                    "minOccur" => { occur = set_range_attr(occur, ctx, value, RangeValue::Min)?; }
                    "maxOccur" => { occur = set_range_attr(occur, ctx, value, RangeValue::Max)?; }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                };
            }

            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;

            let attrs = MSetAttr::new(size, occur);
            Domain::mset(attrs, value_domain)
        }
        #[rustfmt::skip]
        "sequence_domain" => {
            let mut size = Range::Unbounded;
            let mut jectivity = JectivityAttr::None;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "size" => { size = set_range_attr(size, ctx, value, RangeValue::Exact)?; }
                    "minSize" => { size = set_range_attr(size, ctx, value, RangeValue::Min)?; }
                    "maxSize" => { size = set_range_attr(size, ctx, value, RangeValue::Max)?; }
                    "bijective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Bijective)?,
                    "surjective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Surjective)?,
                    "injective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Injective)?,
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                }
            }
            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;
            let attrs = SequenceAttr {
                size,
                jectivity,
                representation,
            };
            Domain::sequence(attrs, value_domain)
        }
        #[rustfmt::skip]
        "function_domain" => {
            let mut size = Range::Unbounded;
            let mut jectivity = JectivityAttr::None;
            let mut partiality = PartialityAttr::Partial;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "size" => { size = set_range_attr(size, ctx, value, RangeValue::Exact)?; }
                    "minSize" => { size = set_range_attr(size, ctx, value, RangeValue::Min)?; }
                    "maxSize" => { size = set_range_attr(size, ctx, value, RangeValue::Max)?; }
                    "bijective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Bijective)?,
                    "surjective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Surjective)?,
                    "injective" => set_jectivity_attr(&mut jectivity, JectivityAttr::Injective)?,
                    "total" => { partiality = PartialityAttr::Total; }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                }
            }
            let input_domain = parse_domain(ctx, field!(node, "domain_from"))?;
            let output_domain = parse_domain(ctx, field!(node, "domain_to"))?;
            let attrs = FuncAttr {
                size,
                jectivity,
                partiality,
                representation,
            };

            Domain::function(attrs, input_domain, output_domain)
        }
        #[rustfmt::skip]
        "relation_domain" => {
            let mut size = Range::Unbounded;
            let mut binary = HashSet::new();
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "size" => { size = set_range_attr(size, ctx, value, RangeValue::Exact)?; }
                    "minSize" => { size = set_range_attr(size, ctx, value, RangeValue::Min)?; }
                    "maxSize" => { size = set_range_attr(size, ctx, value, RangeValue::Max)?; }
                    "reflexive" => { binary.insert(BinaryAttr::Reflexive); },
                    "irreflexive" => { binary.insert(BinaryAttr::Irreflexive); },
                    "coreflexive" => {  binary.insert(BinaryAttr::Coreflexive); }
                    "symmetric" => {  binary.insert(BinaryAttr::Symmetric); }
                    "antiSymmetric" => {  binary.insert(BinaryAttr::Symmetric); }
                    "aSymmetric"=> {  binary.insert(BinaryAttr::ASymmetric); }
                    "transitive"=> {  binary.insert(BinaryAttr::Transitive); }
                    "total"=> {  binary.insert(BinaryAttr::Total); }
                    "connex"=> {  binary.insert(BinaryAttr::Connex); }
                    "Euclidean"=> {  binary.insert(BinaryAttr::Euclidean); }
                    "serial"=> {  binary.insert(BinaryAttr::Serial); }
                    "equivalence"=> {  binary.insert(BinaryAttr::Equivalence); }
                    "partialOrder"=> {  binary.insert(BinaryAttr::PartialOrder); }
                    "leftTotal"=> {  binary.insert(BinaryAttr::LeftTotal); }
                    "rightTotal"=> {  binary.insert(BinaryAttr::RightTotal); }
                    "linearOrder"=> {  binary.insert(BinaryAttr::LinearOrder); }
                    "weakOrder"=> {  binary.insert(BinaryAttr::WeakOrder); }
                    "preOrder"=> {  binary.insert(BinaryAttr::PreOrder); }
                    "strictPartialOrder"=> {  binary.insert(BinaryAttr::StrictPartialOrder); }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                }
            }

            let domains = node
                .children_by_field_name("relation_domain_list", &mut node.walk())
                .map(|n| parse_domain(ctx, n))
                .collect::<Result<_, FatalParseError>>()?;

            let attrs = RelAttr {
                size,
                binary: binary.into_iter().collect(),
                representation,
            };

            Domain::relation(attrs, domains)
        }
        #[rustfmt::skip]
        "partition_domain" => {
            let mut num_parts = Range::Unbounded;
            let mut part_len = Range::Unbounded;
            let mut is_regular = false;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "numParts" => { num_parts = set_range_attr(num_parts, ctx, value, RangeValue::Exact)?; }
                    "minNumParts" => { num_parts = set_range_attr(num_parts, ctx, value, RangeValue::Min)?; }
                    "maxNumParts" => { num_parts = set_range_attr(num_parts, ctx, value, RangeValue::Max)?; }
                    "partSize" => { part_len = set_range_attr(part_len, ctx, value, RangeValue::Exact)?; }
                    "minPartSize" => { part_len = set_range_attr(part_len, ctx, value, RangeValue::Min)?; }
                    "maxPartSize" => { part_len = set_range_attr(part_len, ctx, value, RangeValue::Max)?; }
                    "regular" => { is_regular = true; }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                }
            }

            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;

            let attrs = PartitionAttr {
                num_parts,
                part_len,
                is_regular,
                representation
            };
            Domain::partition(attrs, value_domain)
        }
        #[rustfmt::skip]
        "permutation_domain" => {
            let mut num_moved = Range::Unbounded;
            let mut representation = None;

            for (attr_name, value) in walk_domain_attributes(ctx, node)? {
                match attr_name.as_ref() {
                    "numMoved" => { num_moved = set_range_attr(num_moved, ctx, value, RangeValue::Exact)?; }
                    "minNumMoved" => { num_moved = set_range_attr(num_moved, ctx, value, RangeValue::Min)?; }
                    "maxNumMoved" => { num_moved = set_range_attr(num_moved, ctx, value, RangeValue::Max)?; }
                    "representation" => set_repr_attr(&mut representation, ctx, value)?,
                    _ => todo!(),
                }
            }

            let value_domain = parse_domain(ctx, field!(node, "value_domain"))?;

            let attrs = PermutationAttr { num_moved, representation };
            Domain::permutation(attrs, value_domain)
        }
        "record_domain" => {
            let entries = node
                .named_children(&mut node.walk())
                .map(|n| {
                    Ok::<_, FatalParseError>(Field {
                        name: Name::User(parse_ident(ctx, &field!(n, "name")).into()),
                        value: parse_domain(ctx, field!(n, "domain"))?,
                    })
                })
                .collect::<Result<_, FatalParseError>>()?;
            Domain::record(entries)
        }
        "variant_domain" => {
            let entries = node
                .named_children(&mut node.walk())
                .map(|n| {
                    Ok::<_, FatalParseError>(Field {
                        name: Name::User(parse_ident(ctx, &field!(n, "name")).into()),
                        value: parse_domain(ctx, field!(n, "domain"))?,
                    })
                })
                .collect::<Result<_, FatalParseError>>()?;
            Domain::variant(entries)
        }
        _ => todo!(),
    };

    Ok(domain)
}

enum RangeValue {
    Exact,
    Min,
    Max,
}

fn set_range_attr(
    range: Range<IntVal>,
    ctx: &mut ParseContext,
    node: Option<Node>,
    kind: RangeValue,
) -> Result<Range<IntVal>, FatalParseError> {
    let Some(node) = node else {
        return Err(todo!());
    };

    let value = parse_intval(ctx, node)?;

    Ok(match kind {
        RangeValue::Exact => {
            if range.is_lower_or_upper_bounded() {
                return Err(todo!());
            }
            Range::Single(value)
        }
        RangeValue::Min => match range {
            Range::UnboundedL(ub) => Range::Bounded(value, ub),
            Range::Unbounded => Range::UnboundedL(value),
            _ => return Err(todo!()),
        },
        RangeValue::Max => match range {
            Range::UnboundedR(lb) => Range::Bounded(lb, value),
            Range::Unbounded => Range::UnboundedL(value),
            _ => return Err(todo!()),
        },
    })
}

fn set_repr_attr(
    repr: &mut Option<String>,
    ctx: &mut ParseContext,
    node: Option<Node>,
) -> Result<(), FatalParseError> {
    if repr.is_some() {
        return Err(todo!());
    }
    let Some(node) = node else {
        return Err(todo!());
    };
    *repr = Some(parse_ident(ctx, &node));
    Ok(())
}

fn set_jectivity_attr(
    value: &mut JectivityAttr,
    new_value: JectivityAttr,
) -> Result<(), FatalParseError> {
    *value = match (&value, new_value) {
        (JectivityAttr::None, j) => j,
        (JectivityAttr::Surjective, JectivityAttr::Injective)
        | (JectivityAttr::Injective, JectivityAttr::Surjective) => JectivityAttr::Bijective,
        (_v, _nv) => return Err(todo!()),
    };

    Ok(())
}

fn walk_domain_attributes<'a>(
    ctx: &mut ParseContext,
    node: Node<'a>,
) -> Result<Vec<(String, Option<Node<'a>>)>, FatalParseError> {
    let Some(attributes) = node.child_by_field_name("attrs") else {
        return Ok(vec![]);
    };

    attributes
        .named_children(&mut attributes.walk())
        .map(|attr| {
            let name_node = field!(attr, "attribute");
            let attr_name = &ctx.source_code[name_node.start_byte()..name_node.end_byte()];
            let value_node = attr.child_by_field_name("value");

            Ok((attr_name.to_owned(), value_node))
        })
        .collect()
}

fn parse_enum_domain(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let Some(name) = field!(recover, ctx, node, "name") else {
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
    let Some(ranges_node) = field!(recover, ctx, node, "ranges") else {
        return Ok(None);
    };
    let mut ranges = Vec::new();
    for range in named_children(&ranges_node) {
        let mut parse_bound = |bound| -> Result<Option<EnumVariantVal>, FatalParseError> {
            let saved = ctx.typechecking_context;
            ctx.typechecking_context = TypecheckingContext::Unknown;
            let result = parse_expression(ctx, bound);
            ctx.typechecking_context = saved;
            let Some(expression) = result? else {
                return Ok(None);
            };
            if let Expression::Atomic(_, Atom::Reference(reference)) = expression
                && reference.return_type()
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
