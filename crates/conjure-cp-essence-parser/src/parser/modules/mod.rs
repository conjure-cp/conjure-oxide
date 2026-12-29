//! Resolve modules in declaration order. A definition captures its lexical
//! environment. Each application checks the body in a fresh child scope.

mod application;
mod imports;
mod lower;

use application::apply;
pub(super) use imports::{given, import};

use super::{
    ParseContext,
    domain::parse_domain,
    expression::parse_expression,
    parameterised,
    parse_model::statements,
    traversal::WalkDFS,
    util::{TypecheckingContext, get_tree, named_children},
};
use crate::errors::{FatalParseError, RecoverableParseError};
use conjure_cp_core::{
    Model,
    ast::{
        DeclarationPtr, DomainPtr, Expression as E, Metadata, Moo, Name, ReturnType,
        SymbolTablePtr, Typeable, letting::Substitution,
    },
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::PathBuf,
    rc::Rc,
};
use tree_sitter::{Node, Tree};

type Parsed<T> = Result<Option<T>, FatalParseError>;

#[derive(Clone)]
enum Item {
    Module(Rc<Instance>),
    Template(Rc<Template>),
    Value(E),
    Domain(DomainPtr),
}

struct Instance {
    model: Model,
    exports: BTreeMap<Name, Item>,
}

impl Instance {
    fn captures(&self, decision: &DeclarationPtr) -> bool {
        self.exports
            .values()
            .any(|item| matches!(item, Item::Module(child) if child.captures(decision)))
            || self.model.root().uses_decision(decision)
            || self
                .model
                .objective
                .as_ref()
                .is_some_and(|obj| obj.expression.uses_decision(decision))
            || self.model.symbols().iter_local().any(|(_, d)| {
                d.as_value_letting()
                    .is_some_and(|v| v.uses_decision(decision))
                    || d.domain()
                        .is_some_and(|domain| domain.uses_decision(decision))
            })
    }
}

struct Source {
    text: String,
    tree: Tree,
    path: Option<PathBuf>,
}

#[derive(Clone)]
struct Template {
    // A member may use arguments of its module, but may not expose a
    // local decision to a caller outside that module.
    private_decisions: Vec<DeclarationPtr>,
    name: Name,
    parameters: Vec<Name>,
    source: Rc<Source>,
    body: Range<usize>,
    symbols: SymbolTablePtr,
    scope: Scope,
}

#[derive(Clone, Default)]
pub(super) struct Scope {
    source: Option<Rc<Source>>,
    names: BTreeMap<Name, Item>,
    local: BTreeSet<Name>,
    private: BTreeSet<Name>,
    pub(super) nested: bool,
    files: imports::Files,
    calls: Vec<(std::rc::Weak<Template>, Name)>,
    checks: Rc<RefCell<Vec<E>>>,
    givens: BTreeMap<Name, E>,
}

impl Scope {
    pub(super) fn root(text: &str, tree: &Tree, path: Option<&std::path::Path>) -> Self {
        if !text.contains("module") && !text.contains("import") && !text.contains("solve") {
            return Self::default();
        }
        let path = path.map(PathBuf::from);
        Self {
            source: Some(Rc::new(Source {
                text: text.into(),
                tree: tree.clone(),
                path,
            })),
            ..Default::default()
        }
    }

    pub(super) fn origin(&self, node: Node) -> Option<String> {
        self.nested.then(|| {
            let path = self
                .source
                .as_ref()
                .and_then(|s| s.path.as_ref())
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            format!("{path}:{}", node.start_byte())
        })
    }

    pub(super) fn in_scope(&self) -> bool {
        !self.names.is_empty()
    }

    pub(super) fn contains(&self, name: &Name) -> bool {
        self.local.contains(name)
    }

    pub(super) fn discard_checks(&self, start: usize) {
        self.checks.borrow_mut().truncate(start)
    }

    pub(super) fn check_count(&self) -> usize {
        self.checks.borrow().len()
    }

    /// Check all required instances, even if this filter follows a query.
    /// A decision-dependent guard cannot discard an instance statically.
    pub(super) fn quantify_checks(
        &self,
        start: usize,
        comp: &conjure_cp_core::ast::comprehension::Comprehension,
    ) {
        use conjure_cp_core::ast::{
            ac_operators::ACOperatorKind as Op,
            comprehension::{ComprehensionKind, ComprehensionQualifier as Q},
        };
        fn independent(e: &E, out: &mut Vec<Q>) {
            if let E::And(_, args) = e
                && let Some(terms) = args.unwrap_list_ref()
            {
                for term in terms {
                    independent(term, out);
                }
            } else if e.decision_dependency().is_none()
                && !e.any_expression(|e| matches!(e, E::Comprehension(_, c) if c.module_query))
            {
                // These predicates are evaluated during instantiation,
                // before the rewriter can expand an existential guard.
                use uniplate::Uniplate;
                let guard = e.transform(&|expr| match expr {
                    E::Comprehension(md, c) if c.skip_operator == Some(Op::Or) => {
                        let mut check = c.as_ref().clone();
                        check.module_query = true;
                        E::Comprehension(md, Moo::new(check))
                    }
                    other => other,
                });
                out.push(Q::Condition(guard));
            }
        }
        for check in &mut self.checks.borrow_mut()[start..] {
            let mut all = comp.clone();
            all.kind = ComprehensionKind::Matrix;
            all.skip_operator = Some(Op::And);
            all.return_expression = check.clone();
            all.qualifiers.clear();
            for q in &comp.qualifiers {
                if let Q::Condition(e) = q {
                    independent(e, &mut all.qualifiers);
                } else {
                    all.qualifiers.push(q.clone());
                }
            }
            *check = Op::And.as_expression(E::Comprehension(Metadata::new(), Moo::new(all)));
        }
    }

    pub(super) fn take_checks(&self) -> Vec<E> {
        self.checks.take()
    }

    fn insert(&mut self, name: Name, item: Item) {
        self.local.insert(name.clone());
        self.names.insert(name, item);
    }
}

fn error<T>(ctx: &mut ParseContext, node: Node, msg: impl Into<String>) -> Parsed<T> {
    ctx.record_error(RecoverableParseError::new(msg.into(), Some(node.range())));
    Ok(None)
}

pub(super) fn bare(mut node: Node) -> Node {
    while matches!(node.kind(), "atom" | "sub_atom_expr" | "primary_atom")
        && let Some(child) = node.named_child(0)
    {
        node = child;
    }
    node
}

fn name(ctx: &ParseContext, node: Node) -> Name {
    Name::user(&ctx.source_code[node.byte_range()])
}

fn lookup(ctx: &ParseContext, node: Node) -> Option<Item> {
    let key = name(ctx, node);
    if ctx
        .symbols
        .as_ref()
        .is_some_and(|s| s.read().lookup_local(&key).is_some())
    {
        return None;
    }
    ctx.modules.names.get(&key).cloned()
}

/// Recognise a module path without consuming ordinary record selections.
pub(super) fn handles(ctx: &ParseContext, node: Node) -> bool {
    match node.kind() {
        "identifier" => !ctx.modules.names.is_empty() && lookup(ctx, node).is_some(),
        "index_or_slice" => {
            node.child_by_field_name("selection").is_some()
                && node
                    .child_by_field_name("collection")
                    .is_some_and(|n| handles(ctx, n))
        }
        "apply_expr" | "enum_domain" => node
            .child_by_field_name("function")
            .is_some_and(|f| &ctx.source_code[f.byte_range()] == "solve" || handles(ctx, f)),
        _ => false,
    }
}

pub(super) fn declare(ctx: &mut ParseContext, node: Node) -> Result<bool, FatalParseError> {
    let parameterised = node.kind() == "parameterised_letting";
    let Some(body) = node.child_by_field_name(if parameterised {
        "body"
    } else {
        "expr_or_domain"
    }) else {
        return Ok(false);
    };
    let literal = body.kind() == "module_literal";
    let parameters: Vec<_> = node
        .children_by_field_name("parameter", &mut node.walk())
        .filter_map(|p| p.child_by_field_name("name"))
        .map(|n| name(ctx, n))
        .collect();
    if parameterised {
        if !literal
            && !ctx.modules.nested
            && !WalkDFS::new(&body).any(|n| {
                handles(ctx, n)
                    || (ctx.modules.source.is_some()
                        && n.kind() == "index_or_slice"
                        && n.child_by_field_name("selection").is_some()
                        && n.child_by_field_name("collection")
                            .is_some_and(|base| parameters.contains(&name(ctx, base))))
            })
        {
            return Ok(false);
        }
    } else if !literal && !handles(ctx, bare(body)) {
        return Ok(false);
    }
    if node.has_error() {
        return Ok(true);
    }
    let identifiers = match node.child_by_field_name("variable_list") {
        Some(list) => named_children(&list)
            .filter(|n| !n.is_extra())
            .collect::<Vec<_>>(),
        None => node.child_by_field_name("name").into_iter().collect(),
    };
    let mut names = BTreeSet::new();
    for &ident in &identifiers {
        let key = name(ctx, ident);
        if super::keyword_checks::is_keyword_identifier(&ctx.source_code[ident.byte_range()]) {
            error::<()>(ctx, ident, format!("Keyword '{key}' used as identifier"))?;
        }
        if ctx.is_declared(&key) || !names.insert(key.clone()) {
            error::<()>(
                ctx,
                ident,
                format!("'{key}' is already declared in this scope"),
            )?;
            return Ok(true);
        }
    }
    let Some(&ident) = identifiers.first() else {
        return Ok(false);
    };
    let key = name(ctx, ident);
    if literal && let Some(d) = WalkDFS::new(&body).find(|n| n.kind() == "dominance_relation") {
        error::<()>(ctx, d, "Dominance relations are not supported in modules")?;
        return Ok(true);
    }
    let item = if parameterised || literal {
        // A direct recursive call has no binding in the definition
        // scope. Diagnose it even if nobody instantiates this template.
        // A formal, an outer declaration or a local binding of the same
        // name can instead make the call legal.
        if !parameters.contains(&key)
            && !ctx.modules.names.contains_key(&key)
            && !ctx
                .symbols
                .as_ref()
                .is_some_and(|s| s.read().lookup(&key).is_some())
            && let Some(first) =
                WalkDFS::new(&body).find(|n| n.kind() == "identifier" && name(ctx, *n) == key)
            && first
                .parent()
                .is_some_and(|n| n.child_by_field_name("function") == Some(first))
        {
            error::<()>(ctx, first, format!("Recursive application of '{key}'"))?;
            return Ok(true);
        }
        if parameterised
            && (key == Name::user("solve")
                || tree_sitter::Language::from(tree_sitter_essence::LANGUAGE)
                    .id_for_node_kind(&ctx.source_code[ident.byte_range()], false)
                    != 0)
        {
            error::<()>(
                ctx,
                ident,
                format!("Cannot use built-in name '{key}' for a parameterised letting"),
            )?;
            return Ok(true);
        }
        if parameters.iter().collect::<BTreeSet<_>>().len() != parameters.len() {
            error::<()>(ctx, node, format!("Duplicate parameter of '{key}'"))?;
            return Ok(true);
        }
        if literal && node.child_by_field_name("annotation").is_some() {
            error::<()>(ctx, node, "Only a value can have a result annotation")?;
            return Ok(true);
        }
        if let Some(formal) = node
            .children_by_field_name("parameter", &mut node.walk())
            .find(|p| {
                p.child_by_field_name("operator")
                    .is_some_and(|op| op.kind() == ":")
            })
        {
            error::<()>(ctx, formal, "Use '::' for a parameter type annotation")?;
            return Ok(true);
        }
        let Some(source) = ctx.modules.source.clone() else {
            return Ok(false);
        };
        // A local value can shadow an enclosing module. Preserve this
        // resolution when the definition is later called in a child scope.
        let mut scope = ctx.modules.clone();
        if let Some(symbols) = &ctx.symbols {
            scope
                .names
                .retain(|key, _| symbols.read().lookup_local(key).is_none());
        }
        let template = Rc::new(Template {
            private_decisions: vec![],
            name: key.clone(),
            parameters,
            source,
            body: body.byte_range(),
            symbols: ctx
                .symbols
                .as_ref()
                .map(SymbolTablePtr::detach)
                .unwrap_or_default(),
            scope,
        });
        if parameterised {
            ctx.modules.insert(key, Item::Template(template));
            return Ok(true);
        }
        apply(ctx, node, &template, vec![])?
    } else {
        resolve(ctx, bare(body))?
    };
    let Some(item) = item else { return Ok(true) };
    for key in names {
        match item.clone() {
            module @ Item::Module(_) => ctx.modules.insert(key, module),
            Item::Value(e) => {
                if let Some(s) = &ctx.symbols {
                    s.write().insert(DeclarationPtr::new_value_letting(key, e));
                }
            }
            Item::Domain(d) => {
                if let Some(s) = &ctx.symbols {
                    s.write().insert(DeclarationPtr::new_domain_letting(key, d));
                }
            }
            Item::Template(_) => {
                error::<()>(ctx, body, "A parameterised letting must be fully applied")?;
            }
        }
    }
    Ok(true)
}

pub(super) fn operand(ctx: &mut ParseContext, node: Node) -> Parsed<parameterised::Argument> {
    match resolve(ctx, bare(node))? {
        Some(Item::Value(e)) => Ok(Some(parameterised::Argument::Value(e))),
        Some(Item::Domain(d)) => Ok(Some(parameterised::Argument::Domain(d))),
        Some(_) => error(ctx, node, "Expected a value or a domain"),
        None => Ok(None),
    }
}

fn argument(ctx: &mut ParseContext, node: Node) -> Parsed<Item> {
    let mut inner = ctx.with_new_symbols(ctx.symbols.clone());
    inner.typechecking_context = TypecheckingContext::Unknown;
    inner.inner_typechecking_context = TypecheckingContext::Unknown;
    if handles(&inner, bare(node)) {
        return resolve(&mut inner, bare(node));
    }
    if let Some(d) = parameterised::domain_argument(&inner, node, false) {
        return Ok(parse_domain(&mut inner, d)?.map(Item::Domain));
    }
    Ok(parse_expression(&mut inner, node)?.map(Item::Value))
}

/// Resolve a path one component at a time, in the supplied module.
fn resolve(ctx: &mut ParseContext, node: Node) -> Parsed<Item> {
    match node.kind() {
        "identifier" => Ok(lookup(ctx, node)),
        "index_or_slice" => {
            let Some(collection) = node.child_by_field_name("collection") else {
                return Ok(None);
            };
            let Some(field) = node.child_by_field_name("selection") else {
                return Ok(None);
            };
            let key = Name::user(&ctx.source_code[field.start_byte() + 1..field.end_byte()]);
            match resolve(ctx, collection)? {
                Some(Item::Module(instance)) => {
                    if let Some(item) = instance.exports.get(&key) {
                        return Ok(Some(item.clone()));
                    }
                    if let Some(decl) = instance.model.symbols().lookup_local(&key) {
                        let subst = Substitution::new(ctx.symbols.clone().unwrap_or_default(), &[]);
                        if let Some(d) = decl.as_domain_letting() {
                            return Ok(Some(Item::Domain(subst.domain(&d))));
                        }
                        if let Some(ty) = decl.as_enumerated_type() {
                            return Ok(Some(Item::Domain(ty.to_domain())));
                        }
                        if let Some(e) = decl.as_value_letting()
                            && e.decision_dependency().is_none()
                        {
                            return Ok(Some(Item::Value(subst.expression(&e))));
                        }
                        return error(
                            ctx,
                            field,
                            format!(
                                "'{key}' is a decision of the module. Select it through a solution"
                            ),
                        );
                    }
                    error(
                        ctx,
                        field,
                        format!("Unknown or private module member '{key}'"),
                    )
                }
                Some(Item::Value(e)) => {
                    let Some(ReturnType::Record(fields) | ReturnType::Variant(fields)) =
                        e.try_return_type()
                    else {
                        return error(ctx, collection, "Expected a module, record or variant");
                    };
                    if !fields.iter().any(|f| f.name == key) {
                        return error(ctx, field, format!("Unknown field '{key}' in {e}"));
                    }
                    Ok(Some(Item::Value(E::RecordField(
                        Metadata::new(),
                        Moo::new(e),
                        key,
                    ))))
                }
                Some(_) => error(ctx, collection, "Expected a module or record"),
                None => Ok(None),
            }
        }
        "apply_expr" | "enum_domain" => {
            let Some(f) = node.child_by_field_name("function") else {
                return Ok(None);
            };
            if &ctx.source_code[f.byte_range()] == "solve" {
                let args: Vec<_> = node
                    .children_by_field_name("argument", &mut node.walk())
                    .collect();
                let [arg, mode] = args.as_slice() else {
                    return error(
                        ctx,
                        node,
                        "Expected solve(module, sat), solve(module, count) or solve(module, all)",
                    );
                };
                let Some(module) = module(ctx, *arg)? else {
                    return Ok(None);
                };
                let mode = &ctx.source_code[mode.byte_range()];
                let Some(query) = module.query(ctx.symbols.clone().unwrap_or_default(), mode)
                else {
                    return error(
                        ctx,
                        node,
                        "Expected sat, count or all as the second argument of solve",
                    );
                };
                return Ok(Some(Item::Value(query)));
            }
            let Some(item) = resolve(ctx, f)? else {
                return Ok(None);
            };
            let Item::Template(t) = item else {
                return error(ctx, f, "Expected a parameterised letting");
            };
            let parameters = t.parameters.iter().collect::<Vec<_>>();
            let nodes =
                match parameterised::match_arguments(&t.name, &parameters, ctx.source_code, node) {
                    Ok(nodes) => nodes,
                    Err(e) => {
                        ctx.record_error(*e);
                        return Ok(None);
                    }
                };
            let mut args = vec![];
            for n in nodes {
                let Some(arg) = argument(ctx, n)? else {
                    return Ok(None);
                };
                if matches!(arg, Item::Template(_)) {
                    return error(ctx, n, "A parameterised letting must be fully applied");
                }
                args.push(arg);
            }
            apply(ctx, node, &t, args)
        }
        _ => error(ctx, node, "Expected a module"),
    }
}

fn module(ctx: &mut ParseContext, node: Node) -> Parsed<Rc<Instance>> {
    let before = ctx.errors.len();
    match resolve(ctx, bare(node))? {
        Some(Item::Module(m)) => Ok(Some(m)),
        Some(Item::Template(t)) => error(ctx, node, format!("'{}' must be fully applied", t.name)),
        None if ctx.errors.len() > before => Ok(None),
        _ => error(ctx, node, "Expected a module"),
    }
}

pub(super) fn value(ctx: &mut ParseContext, node: Node) -> Parsed<E> {
    match resolve(ctx, node)? {
        Some(Item::Value(e)) => Ok(parameterised::checked_value(ctx, node, e)),
        Some(_) => error(
            ctx,
            node,
            "Expected a value, got a module, domain or unapplied letting",
        ),
        None => Ok(None),
    }
}

pub(super) fn domain(ctx: &mut ParseContext, node: Node) -> Parsed<DomainPtr> {
    match resolve(ctx, node)? {
        Some(Item::Domain(d)) => Ok(Some(d)),
        Some(_) => error(ctx, node, "Expected a domain"),
        None => Ok(None),
    }
}

pub(super) fn choice(
    ctx: &mut ParseContext,
    node: Node,
    model: &mut Model,
) -> Result<(), FatalParseError> {
    let (Some(ident), Some(target), Some(keyword)) = (
        node.child_by_field_name("name"),
        node.child_by_field_name("module"),
        node.child_by_field_name("find_keyword"),
    ) else {
        return Ok(());
    };
    let key = name(ctx, ident);
    if super::keyword_checks::is_keyword_identifier(&ctx.source_code[ident.byte_range()]) {
        error::<()>(ctx, ident, format!("Keyword '{key}' used as identifier"))?;
    }
    if ctx.is_declared(&key) {
        error::<()>(ctx, ident, format!("'{key}' is already declared"))?;
        return Ok(());
    }
    if let Some(instance) = module(ctx, target)?
        && let Err(msg) = instance.choose(
            model,
            key,
            &ctx.source_code[keyword.byte_range()] == "findAux",
        )
    {
        error::<()>(ctx, node, msg)?;
    }
    Ok(())
}
