//! A parameterised letting is a template for the ordinary expression and
//! domain parsers. Resolve its free names and infer its signature once. At
//! a call, parse the arguments in the caller and build the body with fresh
//! local declarations. No argument binding survives in the model.

mod infer;
mod types;

use std::collections::BTreeMap;
use std::rc::Rc;

use conjure_cp_core::ast::{
    DeclarationKind, DeclarationPtr, DomainPtr, Expression, Metadata, Moo, Name, ReturnType,
    Typeable,
};
use tree_sitter::Node;

use super::ParseContext;
use super::abstract_literal::ambiguous_literal;
use super::atom::{type_accepts, typecheck_result};
use super::domain::parse_domain;
use super::expression::{annotate, parse_expression};
use super::keyword_checks::is_keyword_identifier;
use super::traversal::WalkDFS;
use super::util::TypecheckingContext;
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::{FatalParseError, RecoverableParseError};
use crate::field;

type Check<T> = Result<T, Box<RecoverableParseError>>;

fn error(node: Node, message: impl Into<String>) -> Box<RecoverableParseError> {
    Box::new(RecoverableParseError::new(
        message.into(),
        Some(node.range()),
    ))
}

fn field<'t>(node: Node<'t>, key: &str) -> Check<Node<'t>> {
    node.child_by_field_name(key)
        .ok_or_else(|| error(node, format!("Missing {key}")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Value,
    Domain,
}

impl Kind {
    fn description(self) -> &'static str {
        match self {
            Kind::Value => "a value",
            Kind::Domain => "a domain",
        }
    }
}

/// An actual argument, resolved in the caller's scope.
pub(super) enum Argument {
    Value(Expression),
    Domain(DomainPtr),
}

impl Argument {
    fn kind(&self) -> Kind {
        match self {
            Self::Value(_) => Kind::Value,
            Self::Domain(_) => Kind::Domain,
        }
    }

    fn ty(&self) -> ReturnType {
        match self {
            Self::Value(e) => e.try_return_type().unwrap_or(ReturnType::Unknown),
            Self::Domain(d) => d.return_type(),
        }
    }
}

/// An identifier occurrence in the definition, keyed by its source position.
/// Local generators and comprehension lettings are introduced afresh by the parser.
enum Binding {
    Formal(usize),
    Outer(DeclarationPtr),
    Letting,
}

struct Formal<'a> {
    name: Name,
    node: Node<'a>,
}

impl<'a> Formal<'a> {
    fn annotation(&self) -> Option<Node<'a>> {
        self.node.child_by_field_name("annotation")
    }
}

/// Syntax and resolved names retained until parsing the model finishes.
pub(super) struct Definition<'a> {
    name: Name,
    parameters: Vec<Formal<'a>>,
    body: Node<'a>,
    annotation: Option<(Node<'a>, Node<'a>)>,
    captures: BTreeMap<usize, Binding>,
    signature: infer::Signature,
}

/// Definitions in scope and the substitution for the current expansion.
#[derive(Clone, Default)]
pub(super) struct Lettings<'a> {
    definitions: Rc<BTreeMap<Name, Rc<Definition<'a>>>>,
    captures: Option<&'a BTreeMap<usize, Binding>>,
    arguments: &'a [Argument],
}

impl Lettings<'_> {
    pub(super) fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    fn binding(&self, node: Node) -> Option<&Binding> {
        self.captures?.get(&node.start_byte())
    }

    pub(super) fn argument(&self, node: Node) -> Option<&Argument> {
        match self.binding(node)? {
            Binding::Formal(i) => self.arguments.get(*i),
            _ => None,
        }
    }
}

impl<'a> ParseContext<'a> {
    /// Ordinary declarations and parameterised lettings share a namespace.
    pub(super) fn is_declared(&self, name: &Name) -> bool {
        self.lettings.definitions.contains_key(name)
            || self
                .symbols
                .as_ref()
                .is_some_and(|s| s.read().lookup(name).is_some())
    }

    /// A binder in an expansion can capture an argument. A binder around
    /// an application can capture a free name of the definition. Leave
    /// unrelated comprehensions alone, even when a letting is in scope.
    pub(super) fn may_capture(&self, binder: Node, name: &Name) -> bool {
        if self.lettings.is_empty() || !self.is_declared(name) {
            return false;
        }
        if self.lettings.captures.is_some() {
            return true;
        }
        std::iter::successors(binder.parent(), Node::parent)
            .find(|n| {
                matches!(
                    n.kind(),
                    "comprehension" | "quantifier_expr" | "aggregate_expr"
                )
            })
            .is_some_and(|scope| {
                WalkDFS::new(&scope).any(|n| {
                    matches!(n.kind(), "apply_expr" | "enum_domain")
                        && n.child_by_field_name("function")
                            .is_some_and(|f| self.definition(f).is_some())
                })
            })
    }

    /// Look up a reference in its original lexical scope.
    pub(super) fn declaration(&self, node: Node) -> Option<DeclarationPtr> {
        match self.lettings.binding(node) {
            Some(Binding::Outer(decl)) => Some(decl.clone()),
            Some(_) => None,
            None => self
                .symbols
                .as_ref()?
                .read()
                .lookup(&Name::user(&self.source_code[node.byte_range()])),
        }
    }

    /// Identify a template before interpreting an ordinary function call.
    pub(super) fn definition(&self, node: Node) -> Option<Rc<Definition<'a>>> {
        if self.lettings.is_empty() || node.kind() != "identifier" {
            return None;
        }
        let name = Name::user(&self.source_code[node.byte_range()]);
        let def = self.lettings.definitions.get(&name)?;
        match self.lettings.binding(node) {
            Some(Binding::Letting) => Some(def.clone()),
            None if self.declaration(node).is_none() => Some(def.clone()),
            _ => None,
        }
    }
}

/// Make a definition visible only after its body has been checked.
pub(super) fn declare<'a>(ctx: &mut ParseContext<'a>, node: Node<'a>) {
    if node.has_error() {
        return;
    }
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let def = match definition(ctx, node, name_node) {
        Ok(def) => def,
        Err(e) => {
            ctx.record_error(*e);
            return;
        }
    };
    let name = &def.name;
    let span = span_with_hover(
        &name_node,
        ctx.source_code,
        ctx.source_map,
        HoverInfo {
            description: format!("Parameterised letting: {name}"),
            doc_key: None,
            kind: Some(SymbolKind::LettingVar),
            ty: None,
            decl_span: None,
        },
    );
    ctx.save_decl_span(name.clone(), span);
    Rc::make_mut(&mut ctx.lettings.definitions).insert(name.clone(), Rc::new(def));
}

fn definition<'a>(ctx: &ParseContext, node: Node<'a>, name_node: Node) -> Check<Definition<'a>> {
    let spelling = &ctx.source_code[name_node.byte_range()];
    let name = Name::user(spelling);
    // Built-in operators have literal tokens in the grammar, even when
    // the lexer accepts the same spelling as a name in a declaration.
    let grammar = tree_sitter::Language::from(tree_sitter_essence::LANGUAGE);
    if is_keyword_identifier(spelling)
        || matches!(spelling, "true" | "false")
        || grammar.id_for_node_kind(spelling, false) != 0
    {
        return Err(error(
            name_node,
            format!("Cannot use built-in name '{name}' for a parameterised letting"),
        ));
    }
    if ctx.is_declared(&name) {
        return Err(error(
            name_node,
            format!("'{name}' is already declared in this scope"),
        ));
    }
    let mut parameters = Vec::<Formal>::new();
    for parameter in node.children_by_field_name("parameter", &mut node.walk()) {
        let ident = field(parameter, "name")?;
        let spelling = &ctx.source_code[ident.byte_range()];
        let formal = Name::user(spelling);
        if is_keyword_identifier(spelling) || matches!(spelling, "true" | "false") {
            return Err(error(
                ident,
                format!("Keyword '{formal}' used as identifier"),
            ));
        }
        if parameters.iter().any(|p| p.name == formal) {
            return Err(error(
                ident,
                format!("Duplicate parameter '{formal}' of '{name}'"),
            ));
        }
        if let Some(op) = parameter.child_by_field_name("operator")
            && op.kind() == ":"
        {
            return Err(error(
                op,
                format!(
                    "Parameter '{formal}' cannot have a domain annotation. Use '::' for a type annotation."
                ),
            ));
        }
        parameters.push(Formal {
            name: formal,
            node: parameter,
        });
    }
    let body = field(node, "body")?;
    let annotation = node
        .child_by_field_name("operator")
        .zip(node.child_by_field_name("annotation"));
    if let Some((op, _)) = annotation
        && body.kind() == "domain"
    {
        return Err(error(
            op,
            "Only a value result can have a type or domain annotation",
        ));
    }

    let mut captures = BTreeMap::new();
    let signature = infer::signature(ctx, &name, &parameters, body, annotation, &mut captures)?;
    Ok(Definition {
        name,
        parameters,
        body,
        annotation,
        captures,
        signature,
    })
}

impl Definition<'_> {
    pub(super) fn requires_arguments(&self, node: Node) -> RecoverableParseError {
        *error(
            node,
            format!(
                "Parameterised letting '{}' must be fully applied",
                self.name
            ),
        )
    }

    pub(super) fn is_domain(&self) -> bool {
        self.body.kind() == "domain"
    }

    /// Share the argument matching rules between definitions and applications.
    fn match_arguments<'t>(&self, src: &str, call: Node<'t>) -> Check<Vec<Node<'t>>> {
        let mut matched = vec![None; self.parameters.len()];
        let mut named = false;
        for (i, arg) in call
            .children_by_field_name("argument", &mut call.walk())
            .enumerate()
        {
            let (index, value) = if arg.kind() == "named_argument" {
                named = true;
                let label = arg
                    .child_by_field_name("name")
                    .ok_or_else(|| error(arg, "Missing parameter name"))?;
                let name = Name::user(&src[label.byte_range()]);
                let Some(index) = self.parameters.iter().position(|p| p.name == name) else {
                    return Err(error(
                        label,
                        format!("Unknown parameter '{name}' of '{}'", self.name),
                    ));
                };
                (
                    index,
                    arg.child_by_field_name("value")
                        .ok_or_else(|| error(arg, "Missing argument"))?,
                )
            } else {
                if named {
                    return Err(error(
                        arg,
                        "Positional arguments must precede named arguments",
                    ));
                }
                if i >= matched.len() {
                    return Err(error(
                        arg,
                        format!(
                            "Too many arguments for '{}', expected {}",
                            self.name,
                            matched.len()
                        ),
                    ));
                }
                if arg.kind() == "int_range" {
                    return Err(error(
                        arg,
                        "A range in an application requires an enumerated domain",
                    ));
                }
                (i, arg)
            };
            if matched[index].replace(value).is_some() {
                return Err(error(
                    arg,
                    format!(
                        "Parameter '{}' of '{}' was supplied more than once",
                        self.parameters[index].name, self.name
                    ),
                ));
            }
        }
        matched
            .into_iter()
            .zip(&self.parameters)
            .map(|(node, formal)| {
                node.ok_or_else(|| {
                    error(
                        call,
                        format!("Missing argument '{}' of '{}'", formal.name, self.name),
                    )
                })
            })
            .collect()
    }

    /// Check even unused arguments, then substitute only at occurrences of formals.
    pub(super) fn apply(
        &self,
        ctx: &mut ParseContext,
        call: Node,
        domain: bool,
    ) -> Result<Option<Argument>, FatalParseError> {
        let nodes = match self.match_arguments(ctx.source_code, call) {
            Ok(nodes) => nodes,
            Err(e) => {
                ctx.record_error(*e);
                return Ok(None);
            }
        };
        if domain != self.is_domain() {
            let expected = if domain { "a domain" } else { "a value" };
            ctx.record_error(*error(
                call,
                format!("Expected {expected}, got an application of '{}'", self.name),
            ));
            return Ok(None);
        }

        let mut arguments = Vec::new();
        let mut inner = ctx.with_new_symbols(ctx.symbols.clone());
        inner.typechecking_context = TypecheckingContext::Unknown;
        inner.inner_typechecking_context = TypecheckingContext::Unknown;
        for (i, &node) in nodes.iter().enumerate() {
            let expects_domain = self.signature.expects_domain(i);
            let argument = if (expects_domain || ambiguous_literal(node).is_none())
                && let Some(domain) = domain_argument(&inner, node, expects_domain)
            {
                let Some(d) = parse_domain(&mut inner, domain)? else {
                    return Ok(None);
                };
                Argument::Domain(d)
            } else {
                let Some(value) = parse_expression(&mut inner, node)? else {
                    return Ok(None);
                };
                Argument::Value(value)
            };
            arguments.push(argument);
        }
        if let Err(e) = self.signature.check(self, &nodes, &arguments) {
            inner.record_error(*e);
            return Ok(None);
        }
        let callee = field!(call, "function");
        span_with_hover(
            &callee,
            inner.source_code,
            inner.source_map,
            HoverInfo {
                description: format!("Application of {}", self.name),
                doc_key: None,
                kind: Some(SymbolKind::Function),
                ty: None,
                decl_span: inner.lookup_decl_span(&self.name),
            },
        );

        // The free names in the body belong to the definition. In particular
        // we must not look them up in the caller's generator scopes.
        inner.lettings.captures = Some(&self.captures);
        if !self.annotate_arguments(&mut inner, &nodes, &mut arguments)? {
            return Ok(None);
        }
        inner.lettings.arguments = &arguments;
        let previous = inner.errors.len();
        let expanded = if domain {
            parse_domain(&mut inner, self.body)?.map(Argument::Domain)
        } else {
            let value = match (parse_expression(&mut inner, self.body)?, self.annotation) {
                (Some(expr), Some((op, annotation))) => {
                    annotate(&mut inner, &self.body, expr, op, annotation)?
                }
                (value, _) => value,
            };
            value.map(Argument::Value)
        };
        for e in &mut inner.errors[previous..] {
            e.msg = format!("In application of '{}': {}", self.name, e.msg);
            e.range = Some(call.range());
        }
        Ok(expanded)
    }

    /// A formal's type can depend on another argument. Use the same directional
    /// check as an explicit `::` (in particular for variant alternatives). Keep
    /// the annotation if it supplies missing information, e.g. for an empty set.
    fn annotate_arguments(
        &self,
        ctx: &mut ParseContext,
        nodes: &[Node],
        arguments: &mut [Argument],
    ) -> Result<bool, FatalParseError> {
        for (i, formal) in self.parameters.iter().enumerate() {
            let Some(annotation) = formal.annotation() else {
                continue;
            };
            let mut scope = ctx.with_new_symbols(ctx.symbols.clone());
            scope.lettings.arguments = arguments;
            let Some(domain) = parse_domain(&mut scope, annotation)? else {
                return Ok(false);
            };
            let expected = domain.return_type();
            let actual = arguments[i].ty();
            if !type_accepts(&expected, &actual) {
                ctx.record_error(*error(
                    nodes[i],
                    format!(
                        "Type error in argument '{}' of '{}': expected {expected}, got {actual}",
                        formal.name, self.name
                    ),
                ));
                return Ok(false);
            }
            if expected != actual
                && let Argument::Value(value) = &mut arguments[i]
            {
                *value =
                    Expression::TypeAnnotation(Metadata::new(), Moo::new(value.clone()), domain);
            }
        }
        Ok(true)
    }
}

/// A name or a call can denote a domain in an argument or after `in`.
pub(super) fn domain_argument<'t>(
    ctx: &ParseContext,
    node: Node<'t>,
    expects_domain: bool,
) -> Option<Node<'t>> {
    if node.kind() == "membership_domain" {
        return Some(node);
    }
    let node = if node.kind() == "atom" {
        node.named_child(0)?
    } else {
        node
    };
    let name = match node.kind() {
        "identifier" => node,
        "apply_expr" => node.child_by_field_name("function")?,
        "tuple"
            if expects_domain
                || node
                    .named_child(0)
                    .is_some_and(|entry| domain_argument(ctx, entry, false).is_some()) =>
        {
            return Some(node);
        }
        _ => return None,
    };
    if name.kind() != "identifier" {
        return None;
    }
    if let Some(def) = ctx.definition(name) {
        return def.is_domain().then_some(node);
    }
    if let Some(arg) = ctx.lettings.argument(name) {
        return matches!(arg, Argument::Domain(_)).then_some(node);
    }
    let decl = ctx.declaration(name)?;
    match &*decl.kind() {
        DeclarationKind::EnumeratedType(_) => Some(node),
        DeclarationKind::DomainLetting(_) | DeclarationKind::UnnamedType(_)
            if node.kind() == "identifier" =>
        {
            Some(node)
        }
        _ => None,
    }
}

/// Check a substituted expression in the context of the occurrence it replaces.
pub(super) fn checked_value(
    ctx: &mut ParseContext,
    node: Node,
    value: Expression,
) -> Option<Expression> {
    typecheck_result(
        ctx,
        &node,
        value,
        ctx.typechecking_context,
        ctx.inner_typechecking_context,
    )
}
