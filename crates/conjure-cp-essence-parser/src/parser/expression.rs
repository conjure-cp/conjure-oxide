use std::collections::HashMap;
use std::sync::LazyLock;

use crate::errors::{FatalParseError, ParseError, RecoverableParseError};
use crate::parser::atom::parse_constant;
use crate::parser::domain::parse_domain;
use crate::parser::{ParseContext, parse_ident, parse_name};
use crate::util::{collect, field, map_children_by_field, map_named_children};

use conjure_cp_core::ast::ac_operators::ACOperatorKind;
use conjure_cp_core::ast::comprehension::{Comprehension, ComprehensionQualifier};
use conjure_cp_core::ast::{
    AbstractLiteral, Atom, DeclarationPtr, Domain, Expression, Field, IntVal, Metadata, Moo, Name,
    Range, Reference, SymbolTablePtr,
};
use conjure_cp_core::{domain_int, matrix_expr, range};
use tree_sitter::Node;

enum Builtin {
    Unary(fn(Metadata, Expression) -> Expression),
    Binary(fn(Metadata, Expression, Expression) -> Expression),
    Ternary(fn(Metadata, Expression, Expression, Expression) -> Expression),
    // Quaternary(fn(Expression, Expression, Expression, Expression) -> Expression),
    OptBinary(fn(Metadata, Option<Expression>, Expression) -> Expression),
}

fn moo<T>(a: T) -> Moo<T> {
    Moo::new(a)
}

#[rustfmt::skip]
static BUILTIN_TABLE: LazyLock<HashMap<&'static str, Builtin>> = LazyLock::new(|| {
    use Builtin as B;
    use Expression as E;

    HashMap::from([
        ("sum",                B::Unary(|m, a| E::Sum          (m, moo(a)))),
        ("product",            B::Unary(|m, a| E::Product      (m, moo(a)))),
        ("min",                B::Unary(|m, a| E::Min          (m, moo(a)))),
        ("max",                B::Unary(|m, a| E::Max          (m, moo(a)))),
        ("and",                B::Unary(|m, a| E::And          (m, moo(a)))),
        ("or",                 B::Unary(|m, a| E::Or           (m, moo(a)))),
        ("allDifferent",       B::Unary(|m, a| E::AllDiff      (m, moo(a)))),
        ("factorial",          B::Unary(|m, a| E::Factorial    (m, moo(a)))),
        ("parts",              B::Unary(|m, a| E::Parts        (m, moo(a)))),
        ("participants",       B::Unary(|m, a| E::Participants (m, moo(a)))),
        ("defined",            B::Unary(|m, a| E::Defined      (m, moo(a)))),
        ("range",              B::Unary(|m, a| E::Range        (m, moo(a)))),
        ("permInverse",        B::Unary(|m, a| E::PermInverse  (m, moo(a)))),
        ("toInt",              B::Unary(|m, a| E::ToInt        (m, moo(a)))),
        ("toSet",              B::Unary(|m, a| E::ToSet        (m, moo(a)))),
        ("toMSet",             B::Unary(|m, a| E::ToMSet       (m, moo(a)))),
        ("toRelation",         B::Unary(|m, a| E::ToRelation   (m, moo(a)))),
        ("pred",               B::Unary(|m, a| E::Pred         (m, moo(a)))),
        ("succ",               B::Unary(|m, a| E::Succ         (m, moo(a)))),

        ("allDifferentExcept", B::Binary(|m, a, b| E::AllDifferentExcept (m, moo(a), moo(b)))),
        ("catchUndef",         B::Binary(|m, a, b| E::CatchUndef         (m, moo(a), moo(b)))),
        ("together",           B::Binary(|m, a, b| E::Together           (m, moo(a), moo(b)))),
        ("apart",              B::Binary(|m, a, b| E::Apart              (m, moo(a), moo(b)))),
        ("party",              B::Binary(|m, a, b| E::Party              (m, moo(a), moo(b)))),
        ("image",              B::Binary(|m, a, b| E::Image              (m, moo(a), moo(b)))),
        ("imageSet",           B::Binary(|m, a, b| E::ImageSet           (m, moo(a), moo(b)))),
        ("preImage",           B::Binary(|m, a, b| E::PreImage           (m, moo(a), moo(b)))),
        ("inverse",            B::Binary(|m, a, b| E::Inverse            (m, moo(a), moo(b)))),
        ("restrict",           B::Binary(|m, a, b| E::Restrict           (m, moo(a), moo(b)))),
        ("compose",            B::Binary(|m, a, b| E::Compose            (m, moo(a), moo(b)))),
        ("table",              B::Binary(|m, a, b| E::Table              (m, moo(a), moo(b)))),
        ("negativeTable",      B::Binary(|m, a, b| E::NegativeTable      (m, moo(a), moo(b)))),

        ("flatten",            B::OptBinary(|m, a, b| E::Flatten (m, a.map(moo), moo(b)))),

        ("gcc",                B::Ternary(|m, a, b, c| E::Gcc     (m, moo(a), moo(b), moo(c)))),
        ("atLeast",            B::Ternary(|m, a, b, c| E::AtLeast (m, moo(a), moo(b), moo(c)))),
        ("atMost",             B::Ternary(|m, a, b, c| E::AtMost  (m, moo(a), moo(b), moo(c)))),

    ])
});

pub fn parse_expression(ctx: &mut ParseContext, node: &Node) -> Result<Expression, ParseError> {
    let span = ctx.add_span(node);
    let m = Metadata::with_span_id(span);

    let expr = match dbg!(node.kind()) {
        // basics
        "identifier" => {
            let reference = parse_reference(ctx, node)?;
            Expression::Atomic(m, Atom::Reference(reference))
        }
        "sub_expr" => {
            let inner = field(node, "expression")?;
            parse_expression(ctx, &inner)?
        }
        // literals
        "constant" => {
            let lit = parse_constant(ctx, node)?;
            Expression::Atomic(m, Atom::Literal(lit))
        }
        "tuple_literal" => {
            let elems = parse_child_expressions(ctx, node)?;
            Expression::AbstractLiteral(m, AbstractLiteral::Tuple(elems))
        }
        "matrix_literal" => {
            let elems = map_children_by_field(node, "element", |n| parse_expression(ctx, &n));
            let index_domain = node
                .child_by_field_name("domain")
                .map_or(Ok(Domain::int_ground(vec![])), |n| parse_domain(ctx, &n));
            Expression::AbstractLiteral(m, AbstractLiteral::Matrix(elems?, index_domain?))
        }
        "set_literal" => {
            let elems = parse_child_expressions(ctx, node)?;
            Expression::AbstractLiteral(m, AbstractLiteral::Set(elems))
        }
        "mset_literal" => {
            let elems = parse_child_expressions(ctx, node)?;
            Expression::AbstractLiteral(m, AbstractLiteral::MSet(elems))
        }
        "sequence_literal" => {
            let elems = parse_child_expressions(ctx, node)?;
            Expression::AbstractLiteral(m, AbstractLiteral::Sequence(elems))
        }
        "function_literal" => {
            let pairs = map_named_children(node, |n| {
                let key = field(&n, "key").and_then(|key| parse_expression(ctx, &key));
                let val = field(&n, "value").and_then(|val| parse_expression(ctx, &val));
                Ok((key?, val?))
            })?;
            Expression::AbstractLiteral(m, AbstractLiteral::Function(pairs))
        }
        "record_literal" => {
            let pairs = map_named_children(node, |n| {
                let name = field(&n, "name").map(|name| parse_name(ctx, &name));
                let val = field(&n, "value").and_then(|val| parse_expression(ctx, &val));
                Ok(Field {
                    name: name?,
                    value: val?,
                })
            })?;
            Expression::AbstractLiteral(m, AbstractLiteral::Record(pairs))
        }
        "variant_literal" => {
            let nvp = field(node, "name_value_pair")?;
            let name = field(&nvp, "name").map(|n| parse_name(ctx, &n));
            let value = field(&nvp, "value").and_then(|v| parse_expression(ctx, &v));

            let pair = Field {
                name: name?,
                value: value?,
            };
            Expression::AbstractLiteral(m, AbstractLiteral::Variant(moo(pair)))
        }
        "relation_literal" => {
            let relations = map_children_by_field(node, "tuple", |t| {
                map_children_by_field(&t, "element", |e| parse_expression(ctx, &e))
            })?;
            Expression::AbstractLiteral(m, AbstractLiteral::Relation(relations))
        }
        "partition_literal" => {
            let parts = map_children_by_field(node, "part", |n| {
                map_children_by_field(&n, "element", |e| parse_expression(ctx, &e))
            })?;

            Expression::AbstractLiteral(m, AbstractLiteral::Partition(parts))
        }
        "permutation_literal" => {
            let cycles = map_children_by_field(node, "cycle", |n| {
                map_children_by_field(&n, "element", |e| parse_expression(ctx, &e))
            })?;

            Expression::AbstractLiteral(m, AbstractLiteral::Permutation(cycles))
        }
        // binary operations
        "binary_expr" => parse_binary_expression(ctx, node, m)?,
        // unary operations
        "not_expr" => {
            let inner = field(node, "expression").and_then(|n| parse_expression(ctx, &n))?;
            Expression::Not(m, moo(inner))
        }
        "negative_expr" => {
            let inner = field(node, "expression").and_then(|n| parse_expression(ctx, &n))?;
            Expression::Neg(m, moo(inner))
        }
        "abs_value_expr" => {
            let inner = field(node, "expression").and_then(|n| parse_expression(ctx, &n))?;
            Expression::Abs(m, moo(inner))
        }
        "factorial_expr" => {
            let inner = field(node, "expression").and_then(|n| parse_expression(ctx, &n))?;
            Expression::Factorial(m, moo(inner))
        }
        // other expressions
        "apply_expr" => parse_function_application(ctx, node, m)?,
        "index_or_slice" => {
            let collection = field(node, "collection").and_then(|n| parse_expression(ctx, &n));
            let indices = map_children_by_field(node, "indices", |n| {
                // TODO: null index
                field(&n, "index").and_then(|e| parse_expression(ctx, &e))
            });

            Expression::UnsafeIndex(m, moo(collection?), indices?)
        }
        "from_solution" => {
            let reference = field(node, "variable").and_then(|n| parse_reference(ctx, &n))?;
            Expression::FromSolution(m, Moo::new(Atom::Reference(reference)))
        }
        "quantifier_expr" => {
            // let (_operator, _skip_operator): (fn(_, _) -> Expression, ACOperatorKind) =
            //     match parse_ident(ctx, field!(node, "operator")).as_ref() {
            //         "forAll" => (Expression::And, ACOperatorKind::And),
            //         "exists" => (Expression::Or, ACOperatorKind::Or),
            //         "sum" => (Expression::Sum, ACOperatorKind::Sum),
            //         "min" => (Expression::Min, ACOperatorKind::Min),
            //         "max" => (Expression::Max, ACOperatorKind::Max),
            //         _ => unreachable!(),
            //     };
            //
            // let _domain_node = node.child_by_field_name("domain");
            // let _collection_node = node.child_by_field_name("collection");
            // let _return_expression = parse_expression(ctx, field!(node, "expression"))?;
            //
            // // let mut builder = ComprehensionBuilder::new(ctx.symbols.unwrap()); // TODO: symbol table
            //
            // let _bindings = node
            //     .children_by_field_name("variables", &mut node.walk())
            //     .map(|n| parse_pattern_bindings(ctx, &n))
            //     .collect::<Result<Vec<_>, _>>()?;

            // builder.expression_generator()
            // for guard_node in node.children_by_field_name("guard", &mut node.walk()) {}
            // let comprehension = builder.with_return_value(return_expression);

            // let wrapped_comprehension =
            //     Expression::Comprehension(Metadata::new(), comprehension.into());

            // operator(m, moo(wrapped_comprehension))
            todo!()
        }
        "comprehension_expr" => {
            let symbols = SymbolTablePtr::with_parent(ctx.symbols.clone());
            let return_expression =
                field(node, "expression").and_then(|f| parse_expression(ctx, &f));
            // let cursor = &mut node.walk();
            // let qualifiers = node.children_by_field_name("generator", cursor).map(|n| {
            //     let variables = parse_pattern_bindings(ctx, &field!(n, "variable"))?;
            //     if let Some(domain_node) = node.child_by_field_name("domain") {
            //         let domain = parse_domain(ctx, domain_node)?;
            //         // let decl = DeclarationPtr::new_domain_letting(domain)
            //         // ComprehensionQualifier::Generator { ptr: domain }
            //         todo!()
            //     } else if let Some(collection_node) = node.child_by_field_name("collection") {
            //         todo!()
            //     } else {
            //         unreachable!();
            //     }
            //     Ok::<_, FatalParseError>(())
            // });
            //
            // let generators = map_children_by_field(node, "generator", |n| {
            //     let bindings =
            //         field(&n, "variable").and_then(|v| parse_pattern_bindings(ctx, &v))?;
            //
            //     symbols.read().gen_sym()
            //     let name = Name::Machine()
            //     if let Some(domain) = n.child_by_field_name("domain") {
            //         symbols.write().insert(DeclarationPtr::new_value_letting());
            //         // ComprehensionQualifier::Generator()
            //     }
            // });
            Expression::Comprehension(
                m,
                moo(Comprehension {
                    return_expression: return_expression?,
                    qualifiers: todo!(),
                    skip_operator: None,
                    symbols,
                }),
            )
        }
        "type_annotation" => {
            let expr = field(node, "left").and_then(|n| parse_expression(ctx, &n));
            let domain = field(node, "type").and_then(|n| parse_domain(ctx, &n));
            Expression::TypeAnnotation(m, moo(expr?), domain?)
        }
        "domain_annotation" => {
            let expr = field(node, "left").and_then(|n| parse_expression(ctx, &n));
            let domain = field(node, "domain").and_then(|n| parse_domain(ctx, &n));
            Expression::DomainAnnotation(m, moo(expr?), domain?)
        }
        _ => unreachable!("node kind {}", node.kind()),
    };
    Ok(expr)
}

// fn bind_generator_pattern(
//     ctx: &mut ParseContext,
//     // builder: &mut ComprehensionBuilder,
//     var_node: &Node,
//     var_name: &Name,
//     lettings: &mut Vec<(DeclarationPtr, Expression)>,
// ) -> bool {
//     let mut bindings = Vec::new();
//     if !collect_pattern_bindings(ctx, var_node, &mut Vec::new(), &mut bindings) {
//         return false;
//     }
//
//     let symbols = builder.generator_symboltable();
//     let Some(generator_decl) = symbols.read().lookup_local(var_name) else {
//         ctx.record_error(RecoverableParseError::new(
//             format!("Generator pattern variable {var_name} is not in scope"),
//             Some(var_node.range()),
//         ));
//         return false;
//     };
//
//     for (name, path) in bindings {
//         let mut value = Expression::from(Reference::new(generator_decl.clone()));
//         for index in path {
//             value = Expression::SafeIndex(
//                 Metadata::new(),
//                 moo(value),
//                 vec![Expression::from(Literal::Int(index))],
//             );
//         }
//         let decl = DeclarationPtr::new_value_letting(name, value.clone());
//         symbols.write().insert(decl.clone());
//         lettings.push((decl, value));
//     }
//
//     true
// }

fn parse_child_expressions(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Vec<Expression>, ParseError> {
    map_named_children(node, |n| parse_expression(ctx, &n))
}

fn parse_reference(ctx: &mut ParseContext, node: &Node) -> Result<Reference, ParseError> {
    let name = dbg!(parse_name(ctx, node));
    let symbols = ctx.symbols.write();
    let Some(decl) = symbols.lookup(&name) else {
        ctx.record_error(RecoverableParseError::new(todo!(), Some(node.range())));
        return Err(ParseError);
    };
    Ok(Reference::new(decl))
}

fn parse_pattern_bindings(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Vec<(Name, Vec<i32>)>, ParseError> {
    let mut bindings = vec![];
    collect_pattern_bindings(ctx, node, vec![], &mut bindings)?;
    Ok(bindings)
}

/// Collects the names a generator pattern binds, each with its index path into the generator
/// variable: `(i, _)` binds `i` at path `[1]`, and `(i, (j, k))` binds `k` at path `[2, 2]`.
///
/// Patterns are written as tuples, so an element arrives wrapped in whatever expression nodes a
/// tuple element goes through; only the identifiers at the bottom matter here.
///
/// Returns false for a pattern this cannot read, having recorded an error.
fn collect_pattern_bindings(
    ctx: &mut ParseContext,
    node: &Node,
    path: Vec<i32>,
    bindings: &mut Vec<(Name, Vec<i32>)>,
) -> Result<Option<()>, ParseError> {
    for (i, child) in node.named_children(&mut node.walk()).enumerate() {
        match child.kind() {
            "identifier" => bindings.push((parse_name(ctx, &child), path.clone())),
            "placeholder" => {}
            "tuple" => {
                let mut new_path = path.clone();
                new_path.push(i as i32);
                collect_pattern_bindings(ctx, &child, new_path, bindings)?;
            }
            _ => unreachable!(),
        }
    }

    Ok(Some(()))
}

fn parse_function_application(
    ctx: &mut ParseContext,
    node: &Node,
    meta: Metadata,
) -> Result<Expression, ParseError> {
    let args = map_children_by_field(node, "argument", |n| parse_expression(ctx, &n));
    let fn_node = field(node, "function");

    let (args, fn_node) = (args?, fn_node?);
    let n_args = args.len() as u32;

    let func = match fn_node.kind() {
        "builtin_function" => {
            let name = parse_ident(ctx, &fn_node);
            let Some(builtin) = BUILTIN_TABLE.get(name.as_str()) else {
                unreachable!();
            };
            match builtin {
                Builtin::Unary(f) => match <[_; 1]>::try_from(args) {
                    Ok([a]) => f(meta, a),
                    Err(_) => {
                        ctx.record_error(RecoverableParseError::wrong_arity(
                            name,
                            1,
                            n_args,
                            Some(node.range()),
                        ));
                        return Err(ParseError);
                    }
                },
                Builtin::Binary(f) => match <[_; 2]>::try_from(args) {
                    Ok([a, b]) => f(meta, a, b),
                    Err(_) => {
                        ctx.record_error(RecoverableParseError::wrong_arity(
                            name,
                            2,
                            n_args,
                            Some(node.range()),
                        ));
                        return Err(ParseError);
                    }
                },
                Builtin::Ternary(f) => match <[_; 3]>::try_from(args) {
                    Ok([a, b, c]) => f(meta, a, b, c),
                    Err(_) => {
                        ctx.record_error(RecoverableParseError::wrong_arity(
                            name,
                            3,
                            n_args,
                            Some(node.range()),
                        ));
                        return Err(ParseError);
                    }
                },
                // Builtin::Quaternary(f) => todo!(),
                Builtin::OptBinary(f) => {
                    if let Ok([a]) = <[_; 1]>::try_from(args.clone()) {
                        f(meta, None, a)
                    } else if let Ok([a, b]) = <[_; 2]>::try_from(args) {
                        f(meta, Some(a), b)
                    } else {
                        // TODO: 1 or 2 args accepted
                        ctx.record_error(RecoverableParseError::wrong_arity(
                            name,
                            2,
                            n_args,
                            Some(node.range()),
                        ));
                        return Err(ParseError);
                    }
                }
            }
        }
        "expression" => {
            let function = parse_expression(ctx, &fn_node);

            let [arg] = <[_; 1]>::try_from(args).map_err(|_| {
                ctx.record_error(RecoverableParseError::new(todo!(), Some(node.range())));
                ParseError
            })?;

            Expression::Image(meta, moo(function?), moo(arg))
        }
        _ => unreachable!(),
    };

    Ok(func)
}

#[rustfmt::skip]
pub fn parse_binary_expression(
    ctx: &mut ParseContext,
    node: &Node,
    meta: Metadata,
) -> Result<Expression, ParseError> {
    let left = field(node, "left").and_then(|n| parse_expression(ctx, &n));
    let right = field(node, "right").and_then(|n| parse_expression(ctx, &n));
    let op = field(node, "operator").map(|n| parse_ident(ctx, &n));

    let (left, right, op) = (left?, right?, op?);

    let expr = match op.as_ref() {
        "+"           => Expression::Sum         (meta, moo(matrix_expr![left, right; domain_int!(1..)])),
        "*"           => Expression::Product     (meta, moo(matrix_expr![left, right; domain_int!(1..)])),
        "/\\"         => Expression::And         (meta, moo(matrix_expr![left, right; domain_int!(1..)])),
        "\\/"         => Expression::Or          (meta, moo(matrix_expr![left, right; domain_int!(1..)])),

        "-"           => Expression::Minus       (meta, moo(left), moo(right)),
        "/"           => Expression::UnsafeDiv   (meta, moo(left), moo(right)),
        "%"           => Expression::UnsafeMod   (meta, moo(left), moo(right)),
        "**"          => Expression::UnsafePow   (meta, moo(left), moo(right)),
        "->"          => Expression::Imply       (meta, moo(left), moo(right)),
        "<->"         => Expression::Iff         (meta, moo(left), moo(right)),
        "="           => Expression::Eq          (meta, moo(left), moo(right)),
        "!="          => Expression::Neq         (meta, moo(left), moo(right)),
        "<"           => Expression::Lt          (meta, moo(left), moo(right)),
        "<="          => Expression::Leq         (meta, moo(left), moo(right)),
        ">"           => Expression::Gt          (meta, moo(left), moo(right)),
        ">="          => Expression::Geq         (meta, moo(left), moo(right)),
        "<lex"        => Expression::LexLt       (meta, moo(left), moo(right)),
        "<=lex"       => Expression::LexLeq      (meta, moo(left), moo(right)),
        ">lex"        => Expression::LexGt       (meta, moo(left), moo(right)),
        ">=lex"       => Expression::LexGeq      (meta, moo(left), moo(right)),
        "in"          => Expression::In          (meta, moo(left), moo(right)),
        "subset"      => Expression::Subset      (meta, moo(left), moo(right)),
        "subsetEq"    => Expression::SubsetEq    (meta, moo(left), moo(right)),
        "supset"      => Expression::Supset      (meta, moo(left), moo(right)),
        "supsetEq"    => Expression::SupsetEq    (meta, moo(left), moo(right)),
        "substring"   => Expression::Substring   (meta, moo(left), moo(right)),
        "subsequence" => Expression::Subsequence (meta, moo(left), moo(right)),
        "union"       => Expression::Union       (meta, moo(left), moo(right)),
        "intersect"   => Expression::Intersect   (meta, moo(left), moo(right)),

        _ => unreachable!(),
    };
    Ok(expr)
}
