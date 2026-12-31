//! Record fields and variant alternatives are declarations. A reference
//! to an existing domain does not redeclare any of its members.

use super::ParseContext;
use super::abstract_literal::{typecheck_abstract_literal, variant_field};
use super::atom::type_accepts;
use super::parameterised::{Check, error};
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, SpanId, alloc_span, span_with_hover};
use crate::errors::{FatalParseError, RecoverableParseError};
use conjure_cp_core::ast::letting::types::{Types, Var};
use conjure_cp_core::ast::{
    AbstractLiteral, DeclarationKind as D, Expression, Field, Metadata, Moo, Name, ReturnType as R,
    SymbolTablePtr, Typeable,
};
use std::collections::BTreeMap;
use std::rc::Rc;
use tree_sitter::Node;

/// The declaring type, shared by all its members.
#[derive(Clone)]
pub(super) struct Member {
    owner: Moo<R>,
    // A record literal must supply all the fields of one declaration.
    // A shared name can occur in more than one such declaration.
    other_records: Vec<Moo<R>>,
    index: usize,
    scope: Option<SymbolTablePtr>,
    span: Option<SpanId>,
}

/// One explicit record or variant domain with its declaration sites.
/// Uses of a domain name or a parameterised domain do not add entries.
pub(super) struct Declaration {
    pub owner: R,
    // Record types order fields by name, irrespective of source order.
    pub sites: BTreeMap<Name, tree_sitter::Range>,
}

/// Parser-only names. No extra values or decisions enter the model.
#[derive(Clone, Default)]
pub(super) struct Members(Rc<BTreeMap<Name, Member>>);

fn fields(ty: &R) -> &[Field<R>] {
    match ty {
        R::Record(fields) | R::Variant(fields) => fields,
        _ => &[],
    }
}

impl Members {
    /// Restore the names of an existing model when reading a parameter
    /// file or a standalone expression.
    pub fn from_symbols(mut symbols: Option<SymbolTablePtr>) -> Self {
        let mut members = BTreeMap::new();
        while let Some(scope) = symbols.take() {
            let table = scope.read();
            for (_, decl) in table.iter_local() {
                let declared = match &*decl.kind() {
                    D::DomainLetting(_)
                    | D::Given(_)
                    | D::Find(_)
                    | D::FindAuxiliary(_)
                    | D::Quantified(_) => true,
                    D::ParameterisedLetting(def) => def.is_domain(),
                    _ => false,
                };
                if !declared {
                    continue;
                }
                for ty in decl.return_type().named_types() {
                    let owner = Moo::new(ty.clone());
                    for (index, field) in fields(ty).iter().enumerate() {
                        let member = members.entry(field.name.clone()).or_insert_with(|| Member {
                            owner: owner.clone(),
                            other_records: Vec::new(),
                            index,
                            scope: Some(scope.clone()),
                            span: None,
                        });
                        if member.scope.as_ref() == Some(&scope) {
                            member.add_record(&owner);
                        }
                    }
                }
            }
            symbols.clone_from(table.parent());
        }
        Self(Rc::new(members))
    }

    /// Module parameters and additional names in a grouped module
    /// declaration live only in the parser, outside the AST symbol table.
    pub fn hide(&mut self, name: &Name) {
        if self.0.contains_key(name) {
            Rc::make_mut(&mut self.0).remove(name);
        }
    }

    /// Only names in this scope can conflict with a new declaration.
    pub fn contains_local(&self, name: &Name, scope: &Option<SymbolTablePtr>) -> bool {
        self.0.get(name).is_some_and(|m| m.scope == *scope)
    }
}

impl ParseContext<'_> {
    /// Repeated names must have the same kind and payload type in this
    /// scope. Their enclosing records or variants can differ.
    pub(super) fn declare_members(&mut self, declarations: Vec<Declaration>) {
        for Declaration { owner, sites } in declarations {
            let owner = Moo::new(owner);
            for (index, field) in fields(&owner).iter().enumerate() {
                let name = &field.name;
                let site = sites[name];
                let member = Member {
                    owner: owner.clone(),
                    other_records: Vec::new(),
                    index,
                    scope: self.symbols.clone(),
                    span: None,
                };
                if self.members.contains_local(name, &self.symbols) {
                    let previous = &self.members.0[name];
                    if previous.is_variant() != member.is_variant()
                        || previous.field().value != field.value
                    {
                        self.record_error(RecoverableParseError::new(
                            format!("'{name}' is already declared in {} and cannot also be declared in {owner}", previous.owner),
                            Some(site),
                        ));
                    } else {
                        alloc_span(site, self.source_map, Some(previous.hover()));
                        Rc::make_mut(&mut self.members.0)
                            .get_mut(name)
                            .unwrap()
                            .add_record(&owner);
                    }
                    continue;
                }
                if self.is_declared(name) {
                    self.record_error(RecoverableParseError::new(
                        format!("'{name}' is already declared in this scope"),
                        Some(site),
                    ));
                    continue;
                }
                let span = alloc_span(site, self.source_map, Some(member.hover()));
                self.save_decl_span(name.clone(), span);
                Rc::make_mut(&mut self.members.0).insert(
                    name.clone(),
                    Member {
                        span: Some(span),
                        ..member
                    },
                );
            }
        }
    }

    /// An intervening value or domain binding hides an outer member.
    pub(super) fn member(&self, name: &Name) -> Option<&Member> {
        let member = self.members.0.get(name)?;
        let mut scope = self.symbols.clone();
        while let Some(table) = scope.take() {
            if Some(&table) == member.scope.as_ref() {
                return Some(member);
            }
            let table = table.read();
            if table.lookup_local(name).is_some() {
                return None;
            }
            scope.clone_from(table.parent());
        }
        // A parameter file inherits the problem's member names only.
        Some(member)
    }

    /// Keep just the names visible at a module's definition. Deriving
    /// them from the types of variables would redeclare an outer domain's
    /// members at every use. Module bodies have their own source maps.
    pub(super) fn capture_members(&self, scope: &SymbolTablePtr) -> Members {
        Members(Rc::new(
            self.members
                .0
                .keys()
                .filter_map(|name| {
                    let member = self.member(name)?;
                    Some((
                        name.clone(),
                        Member {
                            scope: Some(scope.clone()),
                            span: None,
                            ..member.clone()
                        },
                    ))
                })
                .collect(),
        ))
    }

    /// An explicit literal uses the same member declarations as a short
    /// constructor. Fields in a record may be written in any order.
    pub(super) fn literal(
        &mut self,
        node: Node,
        value: AbstractLiteral<Expression>,
    ) -> Option<Expression> {
        let mut meta = Metadata::new();
        let entries = match &value {
            AbstractLiteral::Variant(f) => std::slice::from_ref(f.as_ref()),
            AbstractLiteral::Record(fs) => fs.as_slice(),
            _ => return Some(Expression::AbstractLiteral(meta, value)),
        };
        let variant = matches!(value, AbstractLiteral::Variant(_));
        let mut cursor = node.walk();
        let mut syntax = node
            .named_children(&mut cursor)
            .filter(|entry| !entry.is_extra());
        for field in entries {
            let entry = syntax.next().unwrap_or(node);
            let ident = entry.child_by_field_name("name").unwrap_or(entry);
            let Some(member) = self
                .member(&field.name)
                .cloned()
                .filter(|m| m.is_variant() == variant)
            else {
                let kind = if variant {
                    "variant alternative"
                } else {
                    "record field"
                };
                self.record_error(*error(ident, format!("Unknown {kind} '{}'", field.name)));
                return None;
            };
            if variant {
                meta.etype = Some(Moo::new(R::Variant(vec![member.field().clone()])));
            } else {
                let ty = meta
                    .etype
                    .get_or_insert_with(|| member.record_shape(entries));
                if !fields(ty).iter().any(|f| f == member.field()) {
                    self.record_error(*error(
                        ident,
                        format!("Field '{}' does not belong to {ty}", field.name),
                    ));
                    return None;
                }
            }
            if let Some(actual) = field.value.try_return_type()
                && let Err(e) = member
                    .check_payload(&actual, entry.child_by_field_name("value").unwrap_or(ident))
            {
                self.record_error(*e);
                return None;
            }
            span_with_hover(&ident, self.source_code, self.source_map, member.hover());
        }
        if let Some(R::Record(expected)) = meta.etype.as_deref()
            && let Some(missing) = expected
                .iter()
                .find(|f| !entries.iter().any(|g| g.name == f.name))
        {
            self.record_error(*error(
                node,
                format!("Missing record field '{}'", missing.name),
            ));
            return None;
        }
        Some(Expression::AbstractLiteral(meta, value))
    }

    /// Recognise the short form only for a visible alternative.
    pub(super) fn constructor(&self, tag: Node) -> Option<Member> {
        if tag.kind() != "identifier" {
            return None;
        }
        self.member(&Name::user(&self.source_code[tag.byte_range()]))
            .filter(|m| m.is_variant())
            .cloned()
    }
}

/// The names introduced while inferring a parameterised letting, in
/// lexical order. Later qualifiers and pattern bindings can shadow any
/// earlier declaration, including a field or a formal parameter.
#[derive(Clone, Copy)]
pub(super) enum Local {
    Parameter(usize),
    Value(Var),
    Member(Var),
}

impl Local {
    pub fn lookup(locals: &[(Name, Self)], name: &Name) -> Option<Self> {
        locals
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }
}

impl Member {
    /// In a parameter or generator declaration the owner can still
    /// contain type variables. Use those same variables for its literals.
    pub fn in_scope(
        ctx: &ParseContext,
        types: &mut Types,
        locals: &[(Name, Local)],
        name: &Name,
    ) -> Option<(Self, Var)> {
        if let Some(local) = Local::lookup(locals, name) {
            let Local::Member(ty) = local else {
                return None;
            };
            let owner = Moo::new(types.get(ty));
            let index = fields(&owner).iter().position(|f| f.name == *name)?;
            return Some((
                Self {
                    owner,
                    other_records: Vec::new(),
                    index,
                    scope: None,
                    span: None,
                },
                ty,
            ));
        }
        let member = ctx.member(name)?;
        Some((member.clone(), types.known(member.owner().clone())))
    }

    fn add_record(&mut self, owner: &Moo<R>) {
        if matches!(owner.as_ref(), R::Record(_))
            && self.owner != *owner
            && !self.other_records.contains(owner)
        {
            self.other_records.push(owner.clone());
        }
    }

    fn record_shape(&self, entries: &[Field<Expression>]) -> Moo<R> {
        std::iter::once(&self.owner)
            .chain(&self.other_records)
            .find(|ty| {
                let shape = fields(ty);
                shape.len() == entries.len()
                    && shape
                        .iter()
                        .all(|f| entries.iter().any(|e| e.name == f.name))
            })
            // Use the first declaration to diagnose a missing or extra field.
            .unwrap_or(&self.owner)
            .clone()
    }

    /// A declaration containing this name.
    pub fn owner(&self) -> &R {
        &self.owner
    }

    /// The selected field and its declared type.
    pub fn field(&self) -> &Field<R> {
        &fields(&self.owner)[self.index]
    }

    /// Whether the member can construct a variant.
    pub fn is_variant(&self) -> bool {
        matches!(self.owner(), R::Variant(_))
    }

    /// Whether the alternative takes no argument.
    pub fn is_unit(&self) -> bool {
        matches!(&self.field().value, R::Tuple(fields) if fields.is_empty())
    }

    fn hover(&self) -> HoverInfo {
        HoverInfo {
            description: self.field().name.to_string(),
            doc_key: Some(
                if self.is_variant() {
                    "variant"
                } else {
                    "record"
                }
                .into(),
            ),
            kind: Some(SymbolKind::Constant),
            ty: Some(self.field().value.to_string()),
            decl_span: self.span,
        }
    }

    /// A tuple payload such as Pair((1,2)) is a single argument.
    pub fn argument<'a>(&self, node: Node<'a>) -> Check<Option<Node<'a>>> {
        let name = &self.field().name;
        let unit = self.is_unit();
        if node.kind() == "identifier" {
            if unit {
                return Ok(None);
            }
            return Err(error(
                node,
                format!("Alternative '{name}' carries a value. Use {name}(value)."),
            ));
        }
        if unit {
            return Err(error(
                node,
                format!("Alternative '{name}' carries no value. Use {name}."),
            ));
        }
        let mut cursor = node.walk();
        let mut args = node.children_by_field_name("argument", &mut cursor);
        if let (Some(arg), None) = (args.next(), args.next())
            && !matches!(arg.kind(), "named_argument" | "int_range")
        {
            return Ok(Some(arg));
        }
        Err(error(
            node,
            format!("Expected one value for alternative '{name}'"),
        ))
    }

    /// Check the supplied value against the declared field type.
    pub fn check_payload(&self, actual: &R, at: Node) -> Check<()> {
        let Field { name, value } = self.field();
        if type_accepts(value, actual) {
            return Ok(());
        }
        let kind = if self.is_variant() {
            "Alternative"
        } else {
            "Record field"
        };
        Err(error(
            at,
            format!("{kind} '{name}' expects {value}, got {actual}"),
        ))
    }

    /// Lower a bare or applied constructor to a typed variant literal.
    pub fn parse(
        &self,
        ctx: &mut ParseContext,
        node: Node,
    ) -> Result<Option<Expression>, FatalParseError> {
        let arg = match self.argument(node) {
            Ok(arg) => arg,
            Err(e) => {
                ctx.record_error(*e);
                return Ok(None);
            }
        };
        if typecheck_abstract_literal(ctx, &node, "variant") {
            return Ok(None);
        }
        let Some(field) = variant_field(ctx, self.field().name.clone(), arg)? else {
            return Ok(None);
        };
        if let Some(actual) = field.value.try_return_type()
            && let Err(e) = self.check_payload(&actual, arg.unwrap_or(node))
        {
            ctx.record_error(*e);
            return Ok(None);
        }
        let mut meta = Metadata::new();
        meta.etype = Some(Moo::new(R::Variant(vec![self.field().clone()])));
        meta.variant_shorthand = true;
        let tag = node.child_by_field_name("function").unwrap_or(node);
        span_with_hover(&tag, ctx.source_code, ctx.source_map, self.hover());
        Ok(Some(Expression::AbstractLiteral(
            meta,
            AbstractLiteral::Variant(field),
        )))
    }
}
