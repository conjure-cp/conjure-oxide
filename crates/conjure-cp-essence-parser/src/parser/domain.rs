use std::collections::HashSet;
use std::hash::Hash;

use crate::RecoverableParseError;
use crate::errors::ParseError;
use crate::expression::parse_expression;
use crate::parser::ParseContext;
use crate::parser::parse_ident;
use crate::parser::parse_name;
use crate::util::collect;
use crate::util::field;
use crate::util::map_children_by_field;
use crate::util::map_named_children;
use conjure_cp_core::ast::Metadata;
use conjure_cp_core::ast::{
    BinaryAttr, Domain, DomainPtr, Field, FuncAttr, IntVal, JectivityAttr, MSetAttr, Moo, Name,
    PartialityAttr, PartitionAttr, PermutationAttr, Range, RelAttr, SequenceAttr, SetAttr,
};
use tree_sitter::Node;

/// Parse an Essence variable domain into its Conjure AST representation.
pub fn parse_domain(ctx: &mut ParseContext, node: &Node) -> Result<DomainPtr, ParseError> {
    let span = ctx.add_span(node);
    let m = Metadata::with_span_id(span);

    let domain = match dbg!(node.kind()) {
        "bool_domain" => Domain::bool(),
        "int_domain" => {
            let ranges = node
                .child_by_field_name("ranges")
                .map_or(Ok(Vec::new()), |n| parse_ranges(ctx, &n))?;

            Domain::int(ranges)
        }
        "tuple_domain" => {
            let domains = map_named_children(node, |n| parse_domain(ctx, &n))?;
            Domain::tuple(domains)
        }
        "matrix_domain" => {
            let index_domains =
                map_children_by_field(node, "index_domain_list", |n| parse_domain(ctx, &n));
            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n));

            Domain::matrix(value_domain?, index_domains?)
        }
        #[rustfmt::skip]
        "set_domain" => {
            let mut size = Range::Unbounded;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "size" => set_range_attr(&mut size, ctx, value, RangeValue::Exact),
                "minSize" => set_range_attr(&mut size, ctx, value, RangeValue::Min),
                "maxSize" => set_range_attr(&mut size, ctx, value, RangeValue::Max),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                _ => todo!(),
            });

            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n))?;

            attr_res?;
            let attrs = SetAttr {
                size,
                representation,
            };

            Domain::set(attrs, value_domain)
        }
        "mset_domain" => {
            let mut size = Range::Unbounded;
            let mut occur = Range::Unbounded;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "size" => set_range_attr(&mut size, ctx, value, RangeValue::Exact),
                "minSize" => set_range_attr(&mut size, ctx, value, RangeValue::Min),
                "maxSize" => set_range_attr(&mut size, ctx, value, RangeValue::Max),
                "minOccur" => set_range_attr(&mut occur, ctx, value, RangeValue::Min),
                "maxOccur" => set_range_attr(&mut occur, ctx, value, RangeValue::Max),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                _ => todo!(),
            });

            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n))?;

            attr_res?;
            let attrs = MSetAttr::new(size, occur);
            Domain::mset(attrs, value_domain)
        }
        "sequence_domain" => {
            let mut size = Range::Unbounded;
            let mut jectivity = JectivityAttr::None;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "size" => set_range_attr(&mut size, ctx, value, RangeValue::Exact),
                "minSize" => set_range_attr(&mut size, ctx, value, RangeValue::Min),
                "maxSize" => set_range_attr(&mut size, ctx, value, RangeValue::Max),
                "bijective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Bijective),
                "surjective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Surjective),
                "injective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Injective),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                _ => todo!(),
            });

            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n));

            attr_res?;
            let attrs = SequenceAttr {
                size,
                jectivity,
                representation,
            };
            Domain::sequence(attrs, value_domain?)
        }
        "function_domain" => {
            let mut size = Range::Unbounded;
            let mut jectivity = JectivityAttr::None;
            let mut partiality = PartialityAttr::Partial;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "size" => set_range_attr(&mut size, ctx, value, RangeValue::Exact),
                "minSize" => set_range_attr(&mut size, ctx, value, RangeValue::Min),
                "maxSize" => set_range_attr(&mut size, ctx, value, RangeValue::Max),
                "bijective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Bijective),
                "surjective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Surjective),
                "injective" => set_jectivity_attr(&mut jectivity, ctx, JectivityAttr::Injective),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                "total" => {
                    partiality = PartialityAttr::Total;
                    Ok(())
                }
                _ => todo!(),
            });

            let input_domain = field(node, "domain_from").and_then(|n| parse_domain(ctx, &n));
            let output_domain = field(node, "domain_to").and_then(|n| parse_domain(ctx, &n));

            attr_res?;
            let attrs = FuncAttr {
                size,
                jectivity,
                partiality,
                representation,
            };

            Domain::function(attrs, input_domain?, output_domain?)
        }
        "relation_domain" => {
            let mut size = Range::Unbounded;
            let mut binary = HashSet::new();
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "size" => set_range_attr(&mut size, ctx, value, RangeValue::Exact),
                "minSize" => set_range_attr(&mut size, ctx, value, RangeValue::Min),
                "maxSize" => set_range_attr(&mut size, ctx, value, RangeValue::Max),
                "reflexive" => update_attr_set(&mut binary, ctx, BinaryAttr::Reflexive),
                "irreflexive" => update_attr_set(&mut binary, ctx, BinaryAttr::Irreflexive),
                "coreflexive" => update_attr_set(&mut binary, ctx, BinaryAttr::Coreflexive),
                "symmetric" => update_attr_set(&mut binary, ctx, BinaryAttr::Symmetric),
                "antiSymmetric" => update_attr_set(&mut binary, ctx, BinaryAttr::AntiSymmetric),
                "aSymmetric" => update_attr_set(&mut binary, ctx, BinaryAttr::ASymmetric),
                "transitive" => update_attr_set(&mut binary, ctx, BinaryAttr::Transitive),
                "total" => update_attr_set(&mut binary, ctx, BinaryAttr::Total),
                "connex" => update_attr_set(&mut binary, ctx, BinaryAttr::Connex),
                "Euclidean" => update_attr_set(&mut binary, ctx, BinaryAttr::Euclidean),
                "serial" => update_attr_set(&mut binary, ctx, BinaryAttr::Serial),
                "equivalence" => update_attr_set(&mut binary, ctx, BinaryAttr::Equivalence),
                "partialOrder" => update_attr_set(&mut binary, ctx, BinaryAttr::PartialOrder),
                "leftTotal" => update_attr_set(&mut binary, ctx, BinaryAttr::LeftTotal),
                "rightTotal" => update_attr_set(&mut binary, ctx, BinaryAttr::RightTotal),
                "linearOrder" => update_attr_set(&mut binary, ctx, BinaryAttr::LinearOrder),
                "weakOrder" => update_attr_set(&mut binary, ctx, BinaryAttr::WeakOrder),
                "preOrder" => update_attr_set(&mut binary, ctx, BinaryAttr::PreOrder),
                "strictPartialOrder" => update_attr_set(&mut binary, ctx, BinaryAttr::Reflexive),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                _ => todo!(),
            });

            let domains =
                map_children_by_field(node, "relation_domain_list", |n| parse_domain(ctx, &n));

            attr_res?;
            let attrs = RelAttr {
                size,
                binary: binary.into_iter().collect(),
                representation,
            };

            Domain::relation(attrs, domains?)
        }
        // #[rustfmt::skip]
        "partition_domain" => {
            let mut num_parts = Range::Unbounded;
            let mut part_len = Range::Unbounded;
            let mut is_regular = false;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "numParts" => set_range_attr(&mut num_parts, ctx, value, RangeValue::Exact),
                "minNumParts" => set_range_attr(&mut num_parts, ctx, value, RangeValue::Min),
                "maxNumParts" => set_range_attr(&mut num_parts, ctx, value, RangeValue::Max),
                "partSize" => set_range_attr(&mut part_len, ctx, value, RangeValue::Exact),
                "minPartSize" => set_range_attr(&mut part_len, ctx, value, RangeValue::Min),
                "maxPartSize" => set_range_attr(&mut part_len, ctx, value, RangeValue::Max),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                "regular" => {
                    is_regular = true;
                    Ok(())
                }
                _ => todo!(),
            });

            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n));

            attr_res?;
            let attrs = PartitionAttr {
                num_parts,
                part_len,
                is_regular,
                representation,
            };
            Domain::partition(attrs, value_domain?)
        }
        #[rustfmt::skip]
        "permutation_domain" => {
            let mut num_moved = Range::Unbounded;
            let mut representation = None;

            let attr_res = walk_domain_attributes(ctx, node, |ctx, attr, value| match attr {
                "numMoved" => set_range_attr(&mut num_moved, ctx, value, RangeValue::Exact),
                "minNumMoved" => set_range_attr(&mut num_moved, ctx, value, RangeValue::Min),
                "maxNumMoved" => set_range_attr(&mut num_moved, ctx, value, RangeValue::Max),
                "representation" => set_repr_attr(&mut representation, ctx, value),
                _ => todo!(),
            });

            let value_domain = field(node, "value_domain").and_then(|n| parse_domain(ctx, &n));

            attr_res?;
            let attrs = PermutationAttr { num_moved, representation };
            Domain::permutation(attrs, value_domain?)
        }
        "record_domain" => {
            let entries = parse_fields(ctx, node)?;
            Domain::record(entries)
        }
        "variant_domain" => {
            let entries = parse_fields(ctx, node)?;
            Domain::variant(entries)
        }
        _ => todo!(),
    };

    Ok(domain)
}

fn parse_intval(ctx: &mut ParseContext, node: &Node) -> Result<IntVal, ParseError> {
    let expr = parse_expression(ctx, node)?;
    Ok(IntVal::Expr(Moo::new(expr)))
}

pub fn parse_ranges(ctx: &mut ParseContext, node: &Node) -> Result<Vec<Range<IntVal>>, ParseError> {
    collect(node.named_children(&mut node.walk()).map(|n| {
        let val = if let Some(range_node) = n.child_by_field_name("range") {
            let lower = range_node
                .child_by_field_name("lower")
                .map(|n| parse_intval(ctx, &n))
                .transpose();
            let upper = range_node
                .child_by_field_name("upper")
                .map(|n| parse_intval(ctx, &n))
                .transpose();
            Range::new(lower?, upper?)
        } else if let Some(value_node) = n.child_by_field_name("value") {
            let val = parse_intval(ctx, &value_node)?;
            Range::Single(val)
        } else {
            unreachable!()
        };
        Ok(val)
    }))
}

fn parse_fields(ctx: &mut ParseContext, node: &Node) -> Result<Vec<Field<DomainPtr>>, ParseError> {
    map_named_children(node, |n| {
        let name = field(&n, "name").map(|name| parse_name(ctx, &name));
        let value = field(&n, "domain").and_then(|domain| parse_domain(ctx, &domain));
        Ok(Field {
            name: name?,
            value: value?,
        })
    })
}

enum RangeValue {
    Exact,
    Min,
    Max,
}

fn update_attr_set<T: Eq + Hash>(
    set: &mut HashSet<T>,
    ctx: &mut ParseContext,
    value: T,
) -> Result<(), ParseError> {
    match set.insert(value) {
        true => Ok(()),
        false => {
            ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
            Err(ParseError)
        }
    }
}

fn set_range_attr(
    range: &mut Range<IntVal>,
    ctx: &mut ParseContext,
    node: Option<Node>,
    kind: RangeValue,
) -> Result<(), ParseError> {
    let Some(node) = node else {
        todo!();
        return Err(ParseError);
    };

    let value = parse_intval(ctx, &node)?;

    *range = match kind {
        RangeValue::Exact => {
            if range.is_lower_or_upper_bounded() {
                ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
                return Err(ParseError);
            }
            Range::Single(value)
        }
        RangeValue::Min => match range {
            Range::UnboundedL(ub) => Range::Bounded(value, ub.clone()),
            Range::Unbounded => Range::UnboundedL(value),
            _ => {
                ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
                return Err(ParseError);
            }
        },
        RangeValue::Max => match range {
            Range::UnboundedR(lb) => Range::Bounded(lb.clone(), value),
            Range::Unbounded => Range::UnboundedL(value),
            _ => {
                ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
                return Err(ParseError);
            }
        },
    };

    Ok(())
}

fn set_repr_attr(
    repr: &mut Option<String>,
    ctx: &mut ParseContext,
    node: Option<Node>,
) -> Result<(), ParseError> {
    if repr.is_some() {
        ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
        return Err(ParseError);
    }
    let Some(node) = node else {
        ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
        return Err(ParseError);
    };
    *repr = Some(parse_ident(ctx, &node));
    Ok(())
}

fn set_jectivity_attr(
    value: &mut JectivityAttr,
    ctx: &mut ParseContext,
    new_value: JectivityAttr,
) -> Result<(), ParseError> {
    *value = match (&value, new_value) {
        (JectivityAttr::None, j) => j,
        (JectivityAttr::Surjective, JectivityAttr::Injective)
        | (JectivityAttr::Injective, JectivityAttr::Surjective) => JectivityAttr::Bijective,
        (_v, _nv) => {
            ctx.record_error(RecoverableParseError::new(todo!(), todo!()));
            return Err(ParseError);
        }
    };

    Ok(())
}

fn walk_domain_attributes<'a>(
    ctx: &mut ParseContext,
    node: &Node<'a>,
    mut closure: impl FnMut(&mut ParseContext, &str, Option<Node<'a>>) -> Result<(), ParseError>,
) -> Result<(), ParseError> {
    let Some(attributes) = node.child_by_field_name("attrs") else {
        return Ok(());
    };

    map_named_children(&attributes, |attr| {
        let name_node = field(&attr, "attribute")?;
        let attr_name = parse_ident(ctx, &name_node);
        let value_node = attr.child_by_field_name("value");

        closure(ctx, attr_name.as_ref(), value_node)
    })?;

    Ok(())
}

// fn parse_enum_domain(
//     ctx: &mut ParseContext,
//     node: Node,
// ) -> Result<Option<DomainPtr>, FatalParseError> {
//     let Some(name) = field!(recover, ctx, node, "name") else {
//         return Ok(None);
//     };
//     let Some(declaration) = get_declaration_ptr_from_identifier(ctx, name)? else {
//         return Ok(None);
//     };
//     let Some(ty) = declaration.as_enumerated_type().map(|ty| ty.clone()) else {
//         ctx.record_error(RecoverableParseError::new(
//             "Expected an enumerated type".to_owned(),
//             Some(name.range()),
//         ));
//         return Ok(None);
//     };
//     let Some(ranges_node) = field!(recover, ctx, node, "ranges") else {
//         return Ok(None);
//     };
//     let mut ranges = Vec::new();
//     for range in named_children(&ranges_node) {
//         let mut parse_bound = |bound| -> Result<Option<EnumVariantVal>, FatalParseError> {
//             let result = parse_expression(ctx, bound);
//             let Some(expression) = result? else {
//                 return Ok(None);
//             };
//             if let Expression::Atomic(_, Atom::Reference(reference)) = expression
//                 && reference.return_type()
//                     == conjure_cp_core::ast::ReturnType::EnumeratedType(ty.clone())
//             {
//                 return Ok(Some(EnumVariantVal(reference)));
//             }
//             ctx.record_error(RecoverableParseError::new(
//                 "Expected a member of this enumerated type".to_owned(),
//                 Some(bound.range()),
//             ));
//             Ok(None)
//         };
//         if range.kind() == "int_range" {
//             let lower = match range.child_by_field_name("lower") {
//                 Some(bound) => {
//                     let Some(value) = parse_bound(bound)? else {
//                         return Ok(None);
//                     };
//                     Some(value)
//                 }
//                 None => None,
//             };
//             let upper = match range.child_by_field_name("upper") {
//                 Some(bound) => {
//                     let Some(value) = parse_bound(bound)? else {
//                         return Ok(None);
//                     };
//                     Some(value)
//                 }
//                 None => None,
//             };
//             ranges.push(match (lower, upper) {
//                 (Some(a), Some(b)) => Range::Bounded(a, b),
//                 (Some(a), None) => Range::UnboundedR(a),
//                 (None, Some(b)) => Range::UnboundedL(b),
//                 (None, None) => Range::Unbounded,
//             });
//         } else {
//             let Some(value) = parse_bound(range)? else {
//                 return Ok(None);
//             };
//             ranges.push(Range::Single(value));
//         }
//     }
//     Ok(Some(Domain::enumerated(ty, ranges)))
// }
