//! Check a parameterised letting once in its definition scope. Both the
//! definition and its applications survive parsing as ordinary AST nodes.

mod infer;

pub(super) use conjure_cp_core::ast::LettingArgument as Argument;
use conjure_cp_core::ast::{
    Atom, DeclarationKind, DeclarationPtr, Expression, LettingApplication, LettingParameter, Moo,
    Name, ParameterisedLetting, Reference, SymbolTablePtr,
    letting::{
        ResultAnnotation,
        types::{Kind, Signature},
    },
};
use std::ops::Deref;
use tree_sitter::Node;

use super::ParseContext;
use super::abstract_literal::ambiguous_literal;
use super::atom::typecheck_result;
use super::domain::{declared_domain, domain_definition, parse_domain};
use super::expression::parse_expression;
use super::keyword_checks::{is_builtin_operator, is_keyword_identifier};
use super::traversal::WalkDFS;
use super::util::TypecheckingContext;
use crate::diagnostics::diagnostics_api::SymbolKind;
use crate::diagnostics::source_map::{HoverInfo, span_with_hover};
use crate::errors::{FatalParseError, RecoverableParseError};
use crate::field;

pub(super) type Check<T> = Result<T, Box<RecoverableParseError>>;

pub(super) fn error(node: Node, message: impl Into<String>) -> Box<RecoverableParseError> {
    Box::new(RecoverableParseError::new(
        message.into(),
        Some(node.range()),
    ))
}

pub(super) fn field<'t>(node: Node<'t>, key: &str) -> Check<Node<'t>> {
    node.child_by_field_name(key)
        .ok_or_else(|| error(node, format!("Missing {key}")))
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

/// Syntax needed while checking a single definition.
struct Header<'a> {
    name: Name,
    parameters: Vec<Formal<'a>>,
    body: Node<'a>,
    annotation: Option<(Node<'a>, Node<'a>)>,
    signature: Signature,
}

/// Context requirements on an open body, collected at their ordinary
/// check sites and propagated when one definition calls another.
#[derive(Default)]
pub(super) struct Requirements {
    pub dominance: bool,
    pub variables: Vec<DeclarationPtr>,
    pub axes: Vec<DeclarationPtr>,
}

impl Requirements {
    pub(super) fn index(&mut self, arg: &Argument) {
        self.axes
            .extend(arg.dependencies().into_iter().map(|r| r.ptr().clone()));
    }
}

pub(super) struct Definition {
    name: Name,
    declaration: DeclarationPtr,
    template: Moo<ParameterisedLetting>,
}

impl Deref for Definition {
    type Target = ParameterisedLetting;
    fn deref(&self) -> &Self::Target {
        &self.template
    }
}

impl ParseContext<'_> {
    /// Ordinary declarations and parameterised lettings share a namespace.
    pub(super) fn is_declared(&self, name: &Name) -> bool {
        self.symbols
            .as_ref()
            .is_some_and(|s| s.read().lookup_local(name).is_some())
            || self.modules.contains(name)
            || self.members.contains_local(name, &self.symbols)
    }

    /// A generator surrounding an application may have the same spelling
    /// as a free name in the definition.
    pub(super) fn may_capture(&self, binder: Node, name: &Name) -> bool {
        if !self
            .symbols
            .as_ref()
            .is_some_and(|s| s.read().lookup(name).is_some())
        {
            return false;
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

    fn lookup(&self, node: Node) -> Option<DeclarationPtr> {
        let name = Name::user(&self.source_code[node.byte_range()]);
        if self.member(&name).is_some() {
            return None;
        }
        self.symbols.as_ref()?.read().lookup(&name)
    }

    pub(super) fn declaration(&self, node: Node) -> Option<DeclarationPtr> {
        self.lookup(node)
            .filter(|ptr| ptr.as_parameterised_letting().is_none())
    }

    pub(super) fn definition(&self, node: Node) -> Option<Definition> {
        if node.kind() != "identifier" {
            return None;
        }
        let declaration = self.lookup(node)?;
        let template = declaration.as_parameterised_letting()?;
        let name = declaration.name().clone();
        Some(Definition {
            name,
            declaration,
            template,
        })
    }
}

/// Make a definition visible only after its body has been checked.
pub(super) fn declare(ctx: &mut ParseContext, node: Node) -> Result<(), FatalParseError> {
    if node.has_error() {
        return Ok(());
    }
    let Some(name_node) = node.child_by_field_name("name") else {
        return Ok(());
    };
    let header = match definition(ctx, node, name_node) {
        Ok(header) => header,
        Err(e) => {
            ctx.record_error(*e);
            return Ok(());
        }
    };
    // Resolve free names through the definition scope once. After parsing,
    // the references retain their declarations and we can drop the parent
    // link, avoiding a cycle from the definition back to the whole model.
    let symbols = ctx
        .symbols
        .clone()
        .map(SymbolTablePtr::with_parent)
        .unwrap_or_default();
    let mut parameters = Vec::new();
    for (formal, requirement) in header.parameters.iter().zip(&header.signature.parameters) {
        let ty = header.signature.types.get(requirement.ty);
        let declaration = DeclarationPtr::new(
            formal.name.clone(),
            DeclarationKind::LettingParameter(ty, requirement.kind),
        );
        symbols.write().insert(declaration.clone());
        parameters.push(LettingParameter {
            declaration,
            annotation: None,
            variable: false,
            index_domain: false,
        });
    }

    let mut scope = ctx.with_new_symbols(Some(symbols.clone()));
    let mut requirements = Requirements::default();
    scope.template = Some(&mut requirements);
    for formal in &header.parameters {
        if let Some(param) = formal.node.child_by_field_name("name") {
            scope
                .sites
                .declare(formal.name.clone(), param.start_position(), None);
        }
    }
    scope.typechecking_context = TypecheckingContext::Unknown;
    scope.inner_typechecking_context = TypecheckingContext::Unknown;
    for (formal, param) in header.parameters.iter().zip(&mut parameters) {
        if let Some(node) = formal.annotation() {
            let Some(ty) = declared_domain(&mut scope, node)? else {
                return Ok(());
            };
            param.annotation = Some(ty);
        }
    }
    let annotation = if let Some((op, node)) = header.annotation {
        let Some(d) = declared_domain(&mut scope, node)? else {
            return Ok(());
        };
        Some(if op.kind() == ":" {
            ResultAnnotation::Domain(d)
        } else {
            ResultAnnotation::Type(d)
        })
    } else {
        None
    };
    let mut declarations = Vec::new();
    let body = if header.body.kind() == "domain" {
        let Some(d) = domain_definition(&mut scope, header.body, &mut declarations)? else {
            return Ok(());
        };
        Argument::Domain(d)
    } else {
        let Some(e) = parse_expression(&mut scope, header.body)? else {
            return Ok(());
        };
        Argument::Value(e)
    };
    for p in &mut parameters {
        p.variable = requirements.variables.contains(&p.declaration);
        p.index_domain = requirements.axes.contains(&p.declaration);
    }
    symbols.write().parent_mut_unchecked().take();
    let template = ParameterisedLetting::new(
        symbols,
        parameters,
        header.signature,
        body,
        annotation,
        requirements.dominance,
    );
    let name = header.name;
    if !declarations.is_empty() {
        ctx.declare_members(declarations);
        if ctx.members.contains_local(&name, &ctx.symbols) {
            ctx.record_error(*error(
                name_node,
                format!("'{name}' is already declared in this scope"),
            ));
            return Ok(());
        }
    }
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
    if let Some(symbols) = &ctx.symbols {
        symbols.write().insert(DeclarationPtr::new(
            name,
            DeclarationKind::ParameterisedLetting(Moo::new(template)),
        ));
    }
    Ok(())
}

fn definition<'a>(ctx: &ParseContext, node: Node<'a>, name_node: Node) -> Check<Header<'a>> {
    let spelling = &ctx.source_code[name_node.byte_range()];
    let name = Name::user(spelling);
    if is_keyword_identifier(spelling) || is_builtin_operator(spelling) {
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
        if is_keyword_identifier(spelling) {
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

    let signature = infer::signature(ctx, &name, &parameters, body, annotation)?;
    Ok(Header {
        name,
        parameters,
        body,
        annotation,
        signature,
    })
}

/// Share the argument matching rules between definitions and applications.
pub(super) fn match_arguments<'t>(
    function: &Name,
    parameters: &[&Name],
    src: &str,
    call: Node<'t>,
) -> Check<Vec<Node<'t>>> {
    let mut matched = vec![None; parameters.len()];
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
            let Some(index) = parameters.iter().position(|p| **p == name) else {
                return Err(error(
                    label,
                    format!("Unknown parameter '{name}' of '{}'", function),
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
                        function,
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
                    parameters[index], function
                ),
            ));
        }
    }
    matched
        .into_iter()
        .zip(parameters)
        .map(|(node, formal)| {
            node.ok_or_else(|| {
                error(
                    call,
                    format!("Missing argument '{}' of '{}'", formal, function),
                )
            })
        })
        .collect()
}

impl Definition {
    fn match_arguments<'t>(&self, src: &str, call: Node<'t>) -> Check<Vec<Node<'t>>> {
        let names = self
            .parameters
            .iter()
            .map(|p| p.declaration.name())
            .collect::<Vec<_>>();
        let parameters = names.iter().map(|n| &**n).collect::<Vec<_>>();
        match_arguments(&self.name, &parameters, src, call)
    }

    pub(super) fn requires_arguments(&self, node: Node) -> RecoverableParseError {
        *error(
            node,
            format!(
                "Parameterised letting '{}' must be fully applied",
                self.name
            ),
        )
    }

    fn check_context(&self, ctx: &mut ParseContext, args: &[Argument]) -> Result<(), String> {
        if self.requires_dominance {
            if let Some(req) = &mut ctx.template {
                req.dominance = true;
            } else if ctx.root.kind() != "dominance_relation" {
                return Err("fromSolution only allowed inside dominance relations".into());
            }
        }
        for (param, arg) in self.parameters.iter().zip(args) {
            if param.variable {
                let Argument::Value(Expression::Atomic(_, Atom::Reference(r))) = arg else {
                    return Err("fromSolution expects a variable".into());
                };
                if let Some(req) = &mut ctx.template {
                    req.variables.push(r.ptr().clone());
                }
            }
            if param.index_domain {
                let decision = match arg {
                    Argument::Domain(d) => d.decision_dependency(),
                    Argument::Value(e) => e.decision_dependency(),
                };
                if let Some(name) = decision {
                    return Err(format!(
                        "Category error in matrix index domain: `{name}` has category decision. The index domain must be known at instantiation time."
                    ));
                }
                if let Some(req) = &mut ctx.template {
                    req.index(arg);
                }
            }
        }
        Ok(())
    }

    /// Check every argument, even if the result does not use it.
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
            let checks = inner.modules.check_count();
            let p = self.signature.parameters[i];
            let expects_domain = p.kind == Some(Kind::Domain) || p.member.is_some();
            let argument = if super::modules::handles(&inner, super::modules::bare(node)) {
                let Some(arg) = super::modules::operand(&mut inner, node)? else {
                    return Ok(None);
                };
                arg
            } else if (expects_domain || ambiguous_literal(node).is_none())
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
            if inner.modules.check_count() > checks && !self.uses_parameter(i) {
                inner.modules.discard_checks(checks);
            }
            arguments.push(argument);
        }
        let (result_type, result_axes) = match infer::check(self, call, &nodes, &arguments) {
            Ok(ty) => ty,
            Err(e) => {
                inner.record_error(*e);
                return Ok(None);
            }
        };
        if let Err(message) = self.check_context(&mut inner, &arguments) {
            inner.record_error(*error(
                call,
                format!("In application of '{}': {message}", self.name),
            ));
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

        let mut named: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.parent().is_some_and(|p| p.kind() == "named_argument"))
            .map(|(i, _)| i)
            .collect();
        named.sort_by_key(|&i| nodes[i].start_byte());
        Ok(Some(
            LettingApplication {
                function: Reference::new(self.declaration.clone()),
                module: None,
                captures: vec![],
                arguments,
                named,
                result_type,
                result_axes,
            }
            .into_argument(),
        ))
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
    let decl = ctx.declaration(name)?;
    match &*decl.kind() {
        DeclarationKind::EnumeratedType(_) => Some(node),
        DeclarationKind::DomainLetting(_)
        | DeclarationKind::UnnamedType(_)
        | DeclarationKind::LettingParameter(_, Some(Kind::Domain))
            if node.kind() == "identifier" =>
        {
            Some(node)
        }
        _ => None,
    }
}

/// Check the specialised result against the context at the call site.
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

#[cfg(test)]
mod tests;
