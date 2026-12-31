//! Parsing and inference share the same patterns. A declared field can
//! determine the type of an unannotated parameter in a pattern.

use super::{
    ParseContext,
    atom::{common_type, typecheck_result},
    domain::parse_domain,
    expression::parse_expression,
    members::{Local, Member},
    parameterised::{Check, error, field},
    traversal::WalkDFS,
    util::{TypecheckingContext, named_children},
};
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::FatalParseError;
use conjure_cp_core::ast::{
    AbstractLiteral as A, Atom, DeclarationKind, DeclarationPtr, DomainPtr, Expression as E, Field,
    Literal, Metadata, Moo, Name, ReturnType as R, SymbolTablePtr, Typeable,
    letting::types::{Constructor as C, Kind, Operation, Requirement, Types, Var},
    matching::{Arm, Pattern as P},
};
use std::collections::BTreeMap;
use tree_sitter::Node;

fn children(node: Node) -> impl Iterator<Item = Node> {
    (0..node.named_child_count())
        .filter_map(move |i| node.named_child(i as u32))
        .filter(|n| !n.is_extra())
}

pub(super) fn guard(arm: Node) -> Option<Node> {
    children(arm)
        .find(|n| n.kind() == "match_guard")?
        .child_by_field_name("condition")
}

type Sites<'a> = BTreeMap<Name, Node<'a>>;

/// A bare name at the start of a match arm is an alternative. A bare
/// generator binds the element unless the name is a unit alternative.
pub(super) enum Head {
    Alternative,
    Binding,
}

impl Head {
    /// Resolve a generator using the element type, or a visible alternative
    /// when a parameter's type is still unknown.
    pub fn generator(
        ctx: &ParseContext,
        node: Node,
        element: &R,
        lookup: impl FnOnce(&Name) -> Option<Member>,
    ) -> Self {
        if node.kind() != "identifier" {
            return Self::Binding;
        }
        let name = Name::user(&ctx.source_code[node.byte_range()]);
        let unit = match element {
            R::Variant(fields) if fields.iter().any(|f| f.name == name) => fields
                .iter()
                .any(|f| f.name == name && matches!(&f.value, R::Tuple(items) if items.is_empty())),
            // A collection of singleton variants may not contain this tag.
            R::Unknown | R::Variant(_) => {
                lookup(&name).is_some_and(|m| m.is_variant() && m.is_unit())
            }
            _ => false,
        };
        if unit {
            Self::Alternative
        } else {
            Self::Binding
        }
    }
}

pub(super) fn pattern<'a>(
    ctx: &ParseContext,
    locals: &[(Name, Local)],
    node: Node<'a>,
    axes: &[(usize, DomainPtr)],
    head: Head,
) -> Check<(P, Sites<'a>)> {
    fn read<'a>(
        ctx: &ParseContext,
        locals: &[(Name, Local)],
        node: Node<'a>,
        axes: &[(usize, DomainPtr)],
        alternative: bool,
        sites: &mut Sites<'a>,
    ) -> Check<P> {
        let source = |n: Node| &ctx.source_code[n.byte_range()];
        let name = |n: Node| Name::user(source(n));
        let item = |n, sites: &mut Sites<'a>| read(ctx, locals, n, axes, false, sites);
        let row = |n, sites: &mut Sites<'a>| {
            children(n)
                .map(|node| item(node, sites))
                .collect::<Check<Vec<_>>>()
        };
        let unit = || P::Compound(A::Tuple(Vec::new()));
        let entry = |n: Node<'a>, sites: &mut Sites<'a>| -> Check<Field<P>> {
            let name = name(field(n, "name")?);
            let value = if n.kind() == "unit_variant" {
                unit()
            } else {
                item(field(n, "value")?, sites)?
            };
            Ok(Field { name, value })
        };
        // A generator can look like an ordinary expression up to the
        // separator. Inspect the syntax before resolving any of its names.
        let mut node = node;
        while matches!(node.kind(), "atom" | "arithmetic_expr") {
            node = children(node)
                .next()
                .ok_or_else(|| error(node, "Expected a pattern"))?;
        }
        Ok(P::Compound(match node.kind() {
            "identifier" => {
                if source(node) == "_" {
                    return Ok(P::Wildcard);
                }
                // Inference has not yet entered formals and earlier pattern
                // bindings in the symbol table. They can hide an enum literal.
                let binding = name(node);
                if Local::lookup(locals, &binding).is_none()
                    && let Some(decl) = ctx.declaration(node)
                    && let Some(expr) = decl.as_value_letting()
                    && let E::Atomic(
                        _,
                        Atom::Literal(value @ (Literal::EnumVariant(_) | Literal::Unnamed(_))),
                    ) = &*expr
                {
                    return Ok(P::Literal(value.clone()));
                }
                if !alternative {
                    if sites.insert(binding.clone(), node).is_some() {
                        return Err(error(
                            node,
                            format!("Repeated binding '{binding}' in pattern"),
                        ));
                    }
                    return Ok(P::Bind(binding));
                }
                A::Variant(Moo::new(Field {
                    name: binding,
                    value: unit(),
                }))
            }
            "constant" | "negative_expr" | "negative_pattern" => {
                let value = match source(node) {
                    "true" => Literal::Bool(true),
                    "false" => Literal::Bool(false),
                    _ => {
                        let text = if node.kind() == "constant" {
                            source(node).to_owned()
                        } else {
                            // Nested patterns are read as ordinary literals,
                            // so the minus can have an expression wrapper.
                            let expr = if node.kind() == "negative_expr" {
                                field(node, "expression")?
                            } else {
                                node
                            };
                            let integer = children(expr)
                                .next()
                                .filter(|c| c.kind() == "constant")
                                .and_then(|c| c.child_by_field_name("integer"))
                                .ok_or_else(|| {
                                    error(node, "Expected a negative integer in the pattern")
                                })?;
                            format!("-{}", source(integer))
                        };
                        Literal::Int(
                            text.parse()
                                .map_err(|_| error(node, "Expected an integer in the pattern"))?,
                        )
                    }
                };
                return Ok(P::Literal(value));
            }
            "apply_expr" => {
                let mut children = children(node);
                let Some(tag) = children.next().filter(|n| n.kind() == "identifier") else {
                    return Err(error(node, "Expected a variant alternative"));
                };
                let Some(value) = children.next().filter(|_| children.next().is_none()) else {
                    return Err(error(
                        node,
                        "Expected one pattern for the value of the alternative",
                    ));
                };
                A::Variant(Moo::new(Field {
                    name: name(tag),
                    value: item(value, sites)?,
                }))
            }
            "variant" => A::Variant(Moo::new(entry(
                children(node)
                    .next()
                    .ok_or_else(|| error(node, "Expected an alternative"))?,
                sites,
            )?)),
            "record" => {
                let mut fields: Vec<Field<P>> = Vec::new();
                for child in children(node) {
                    let field = entry(child, sites)?;
                    if fields.iter().any(|f| f.name == field.name) {
                        return Err(error(
                            child,
                            format!("Repeated field '{}' in record pattern", field.name),
                        ));
                    }
                    fields.push(field);
                }
                A::Record(fields)
            }
            "matrix" => {
                let domain = node.child_by_field_name("domain");
                let entries = children(node)
                    .filter(|n| Some(*n) != domain)
                    .map(|n| item(n, sites))
                    .collect::<Check<_>>()?;
                if let Some((_, axis)) = axes.iter().find(|(id, _)| *id == node.id()) {
                    A::Matrix(entries, axis.clone())
                } else {
                    return Ok(P::List(entries));
                }
            }
            "tuple" => A::Tuple(row(node, sites)?),
            "sequence_literal" => A::Sequence(row(node, sites)?),
            "set_literal" => A::Set(row(node, sites)?),
            "mset_literal" => A::MSet(row(node, sites)?),
            "function_literal" => A::Function(
                children(node)
                    .map(|n| {
                        let [k, v]: [P; 2] = row(n, sites)?
                            .try_into()
                            .map_err(|_| error(n, "Expected a mapping"))?;
                        Ok((k, v))
                    })
                    .collect::<Check<_>>()?,
            ),
            "relation_literal" => A::Relation(
                children(node)
                    .map(|n| row(n, sites))
                    .collect::<Check<_>>()?,
            ),
            "partition_literal" => A::Partition(
                children(node)
                    .map(|n| row(n, sites))
                    .collect::<Check<_>>()?,
            ),
            "permutation_literal" => A::Permutation(
                children(node)
                    .map(|n| row(n, sites))
                    .collect::<Check<_>>()?,
            ),
            _ => return Err(error(node, "Expected a pattern")),
        }))
    }
    let mut sites = Sites::new();
    let alternative = matches!(head, Head::Alternative);
    let pattern = read(ctx, locals, node, axes, alternative, &mut sites)?;
    pattern.validate().map_err(|e| error(node, e.to_string()))?;
    Ok((pattern, sites))
}

/// Constrain each projection and return the types of the names it binds.
pub(super) fn bindings(
    ctx: &ParseContext,
    locals: &[(Name, Local)],
    pattern: &P,
    subject: Var,
    types: &mut Types,
    operations: &mut Vec<Operation>,
    node: Node,
) -> Check<Vec<(Name, Var)>> {
    struct Context<'a, 't, 'source> {
        ctx: &'a ParseContext<'source>,
        locals: &'a [(Name, Local)],
        types: &'a mut Types,
        operations: &'a mut Vec<Operation>,
        names: Vec<(Name, Var)>,
        node: Node<'t>,
    }
    impl Context<'_, '_, '_> {
        fn member_type(&mut self, name: &Name, variant: bool) -> Check<Var> {
            let Some((_, owner)) = Member::in_scope(self.ctx, self.types, self.locals, name)
                .filter(|(m, _)| m.is_variant() == variant)
            else {
                let kind = if variant {
                    "alternative"
                } else {
                    "record field"
                };
                return Err(error(self.node, format!("Unknown {kind} '{name}'")));
            };
            Ok(self.types.field(owner, name).expect("declared member"))
        }

        fn check(&mut self, p: &P, ty: Var) -> Check<()> {
            // Unify the outer shape first. This gives a nested pattern its
            // actual subject type, including implicit solution fields in
            // patterns such as (SAT(s), x).
            let mut children = Vec::<(&P, Var)>::new();
            let expected = match p {
                P::Wildcard => return Ok(()),
                P::Bind(name) => {
                    self.names.push((name.clone(), ty));
                    return Ok(());
                }
                P::Literal(lit) => self.types.known(lit.return_type()),
                P::Compound(A::Variant(field)) => {
                    if !self.types.require(ty, Requirement::Variant) {
                        return Err(error(
                            self.node,
                            format!(
                                "Expected a variant for pattern {p}, got {}",
                                self.types.get(ty)
                            ),
                        ));
                    }
                    let name = &field.name;
                    let result = if let Some(result) = self.types.field(ty, name) {
                        result
                    } else {
                        // This arm can target an alternative absent from a
                        // particular application, e.g. unbox(None).
                        let value = self.member_type(name, true)?;
                        if self.types.get(ty) == R::Unknown {
                            let row = self.types.named_fields(
                                vec![Field {
                                    name: name.clone(),
                                    value,
                                }],
                                true,
                            );
                            self.types.unify(ty, row);
                        }
                        value
                    };
                    if matches!(&field.value, P::Compound(A::Tuple(items)) if items.is_empty())
                        && let payload = self.types.get(result)
                        && payload != R::Unknown
                        && payload != R::Tuple(Vec::new())
                    {
                        return Err(error(
                            self.node,
                            format!(
                                "Alternative '{name}' carries a value of type {payload}. Use {name}(_) to ignore it."
                            ),
                        ));
                    }
                    return self.check(&field.value, result);
                }
                P::Compound(A::Record(fields)) => {
                    if !self.types.require(ty, Requirement::Record) {
                        return Err(error(
                            self.node,
                            format!(
                                "Expected a record for pattern {p}, got {}",
                                self.types.get(ty)
                            ),
                        ));
                    }
                    for field in fields {
                        let name = &field.name;
                        let result = if let Some(value) = self.types.field(ty, name) {
                            value
                        } else if self.types.get(ty) == R::Unknown {
                            let result = self.member_type(name, false)?;
                            self.operations.push(Operation::Field {
                                record: ty,
                                name: name.clone(),
                                result,
                            });
                            result
                        } else {
                            return Err(error(self.node, format!("Unknown record field '{name}'")));
                        };
                        self.check(&field.value, result)?;
                    }
                    return Ok(());
                }
                P::Compound(A::Tuple(items)) => {
                    let mut fields = Vec::new();
                    for item in items {
                        let field = self.types.fresh();
                        children.push((item, field));
                        fields.push(field);
                    }
                    self.types.construct(C::Tuple, fields)
                }
                P::Compound(A::Function(entries)) => {
                    let key = self.types.fresh();
                    let value = self.types.fresh();
                    for (k, v) in entries {
                        children.push((k, key));
                        children.push((v, value));
                    }
                    self.types.construct(C::Function, vec![key, value])
                }
                P::Compound(A::Relation(rows)) => {
                    let Some(row) = rows.first() else {
                        return self
                            .types
                            .require(ty, Requirement::Relation)
                            .then_some(())
                            .ok_or_else(|| error(self.node, "Expected a relation"));
                    };
                    let fields: Vec<_> = row.iter().map(|_| self.types.fresh()).collect();
                    for row in rows {
                        if row.len() != fields.len() {
                            return Err(error(self.node, "Relation rows have different arities"));
                        }
                        for (item, &field) in row.iter().zip(&fields) {
                            children.push((item, field));
                        }
                    }
                    self.types.construct(C::Relation, fields)
                }
                P::Compound(A::Partition(rows) | A::Permutation(rows)) => {
                    let element = self.types.fresh();
                    for row in rows {
                        children.extend(row.iter().map(|item| (item, element)));
                    }
                    let head = if matches!(p, P::Compound(A::Partition(_))) {
                        C::Partition
                    } else {
                        C::Permutation
                    };
                    self.types.construct(head, vec![element])
                }
                P::List(items)
                | P::Compound(
                    A::Matrix(items, _) | A::Sequence(items) | A::Set(items) | A::MSet(items),
                ) => {
                    let element = self.types.fresh();
                    children.extend(items.iter().map(|item| (item, element)));
                    let head = match p {
                        P::Compound(A::Sequence(_)) => C::Sequence,
                        P::Compound(A::Set(_)) => C::Set,
                        P::Compound(A::MSet(_)) => C::MSet,
                        _ => C::Matrix,
                    };
                    self.types.construct(head, vec![element])
                }
            };
            if !self.types.unify(expected, ty) {
                return Err(error(
                    self.node,
                    format!(
                        "Pattern {p} expects {}, got {}",
                        self.types.get(expected),
                        self.types.get(ty)
                    ),
                ));
            }
            for (child, field) in children {
                self.check(child, field)?;
            }
            Ok(())
        }
    }

    let mut check = Context {
        ctx,
        locals,
        types,
        operations,
        names: Vec::new(),
        node,
    };
    check.check(pattern, subject)?;
    check
        .types
        .resolve_operations(check.operations)
        .map_err(|m| error(node, m))?;
    Ok(check.names)
}

pub(super) struct CheckedPattern<'a> {
    pub pattern: P,
    sites: Sites<'a>,
    pub bindings: Vec<DeclarationPtr>,
}

impl CheckedPattern<'_> {
    /// Link uses to this pattern, even when its names shadow outer declarations.
    pub(super) fn record_spans(&self, ctx: &mut ParseContext) {
        for ptr in &self.bindings {
            let name = ptr.name().clone();
            let ty = ptr.return_type();
            let span = span_with_hover(
                &self.sites[&name],
                ctx.source_code,
                ctx.source_map,
                HoverInfo {
                    description: format!("Pattern binding {name}"),
                    doc_key: None,
                    kind: Some(SymbolKind::LettingVar),
                    ty: (ty != R::Unknown).then(|| ty.to_string()),
                    decl_span: None,
                },
            );
            ctx.save_decl_span(name, span);
        }
    }
}

/// Index domains refer to the enclosing scope. Introduce the pattern's
/// new names only after reading those domains and checking the subject.
pub(super) fn checked_pattern<'a>(
    ctx: &mut ParseContext,
    at: Node<'a>,
    ty: &R,
    head: Head,
) -> Result<Option<CheckedPattern<'a>>, FatalParseError> {
    let mut axes = Vec::new();
    for matrix in WalkDFS::new(&at).filter(|n| n.kind() == "matrix") {
        if let Some(d) = matrix.child_by_field_name("domain") {
            let Some(axis) = parse_domain(ctx, d)? else {
                return Ok(None);
            };
            axes.push((matrix.id(), axis));
        }
    }
    let mut types = Types::default();
    let subject = types.known(ty.clone());
    match pattern(ctx, &[], at, &axes, head).and_then(|(pattern, sites)| {
        let names = bindings(ctx, &[], &pattern, subject, &mut types, &mut Vec::new(), at)?;
        let bindings = names
            .into_iter()
            .map(|(name, ty)| {
                DeclarationPtr::new(
                    name,
                    DeclarationKind::LettingParameter(types.get(ty), Some(Kind::Value)),
                )
            })
            .collect();
        Ok(CheckedPattern {
            pattern,
            sites,
            bindings,
        })
    }) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(err) => {
            ctx.record_error(*err);
            Ok(None)
        }
    }
}

fn operand(
    ctx: &mut ParseContext,
    node: Node,
    boolean: bool,
) -> Result<Option<E>, FatalParseError> {
    let mut inner = ctx.with_new_symbols(ctx.symbols.clone());
    inner.typechecking_context = TypecheckingContext::Unknown;
    inner.inner_typechecking_context = TypecheckingContext::Unknown;
    let value = parse_expression(&mut inner, node)?;
    if boolean
        && let Some(ty) = value.as_ref().and_then(E::try_return_type)
        && !matches!(ty, R::Unknown | R::Bool)
    {
        ctx.record_error(*error(
            node,
            format!("Expected a Boolean condition, got {ty}"),
        ));
        return Ok(None);
    }
    Ok(value)
}

pub(super) fn parse(ctx: &mut ParseContext, node: &Node) -> Result<Option<E>, FatalParseError> {
    if node.has_error() {
        return Ok(None);
    }
    let value = if node.kind() == "if_expr" {
        let (Some(c), Some(yes), Some(no)) = (
            node.child_by_field_name("condition"),
            node.child_by_field_name("consequence"),
            node.child_by_field_name("alternative"),
        ) else {
            return Ok(None);
        };
        let Some(c) = operand(ctx, c, true)? else {
            return Ok(None);
        };
        let Some(yes) = operand(ctx, yes, false)? else {
            return Ok(None);
        };
        let Some(no) = operand(ctx, no, false)? else {
            return Ok(None);
        };
        if let (Some(a), Some(b)) = (yes.try_return_type(), no.try_return_type())
            && common_type(&a, &b).is_none()
        {
            ctx.record_error(*error(
                *node,
                format!("Incompatible branch types {a} and {b}"),
            ));
            return Ok(None);
        }
        E::IfThenElse(Metadata::new(), Moo::new(c), Moo::new(yes), Moo::new(no))
    } else {
        let Some(subject) = node.child_by_field_name("subject") else {
            return Ok(None);
        };
        let Some(subject) = operand(ctx, subject, false)? else {
            return Ok(None);
        };
        let mut arms: Vec<Arm> = Vec::new();
        let mut result = R::Unknown;
        for arm in named_children(node).filter(|n| n.kind() == "match_arm") {
            let (Some(at), Some(body)) = (
                arm.child_by_field_name("pattern"),
                arm.child_by_field_name("body"),
            ) else {
                return Ok(None);
            };
            let ty = subject.try_return_type().unwrap_or(R::Unknown);
            let Some(checked) = checked_pattern(ctx, at, &ty, Head::Alternative)? else {
                return Ok(None);
            };
            let pattern = &checked.pattern;
            if let Some(earlier) = arms
                .iter()
                .find(|a| a.guard.is_none() && a.pattern.covers(pattern))
            {
                ctx.record_error(*error(
                    at,
                    format!(
                        "Pattern {pattern} is already covered by {}",
                        earlier.pattern
                    ),
                ));
                return Ok(None);
            }
            let scope = ctx
                .symbols
                .clone()
                .map(SymbolTablePtr::with_parent)
                .unwrap_or_default();
            // Declaration links for an arm shadow outer names just as its
            // symbols do. The next arm starts with the enclosing links.
            let mut local = ctx.with_new_symbols(Some(scope.clone()));
            checked.record_spans(&mut local);
            for ptr in checked.bindings {
                scope.write().insert(ptr);
            }
            let condition = if let Some(condition) = guard(arm) {
                let Some(test) = operand(&mut local, condition, true)? else {
                    return Ok(None);
                };
                Some(test)
            } else {
                None
            };
            let Some(body) = operand(&mut local, body, false)? else {
                return Ok(None);
            };
            *scope.write().parent_mut_unchecked() = None;
            let ty = body.try_return_type().unwrap_or(R::Unknown);
            let Some(merged) = common_type(&result, &ty) else {
                ctx.record_error(*error(
                    arm,
                    format!("Incompatible arm types {result} and {ty}"),
                ));
                return Ok(None);
            };
            result = merged;
            arms.push(Arm {
                bare_alternative: at.kind() == "identifier"
                    && matches!(pattern, P::Compound(A::Variant(_))),
                pattern: checked.pattern,
                scope,
                guard: condition,
                body,
            });
        }
        if arms.is_empty() {
            return Ok(None);
        }
        E::Match(Metadata::new(), Moo::new(subject), arms)
    };
    Ok(typecheck_result(
        ctx,
        node,
        value,
        ctx.typechecking_context,
        ctx.inner_typechecking_context,
    ))
}
