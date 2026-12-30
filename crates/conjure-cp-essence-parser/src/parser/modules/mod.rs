//! Resolve modules in declaration order. A definition captures its lexical
//! environment. Each application checks the body in a fresh child scope.

mod application;
mod imports;
#[cfg(test)]
mod tests;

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
        DeclarationKind, DeclarationPtr, DomainPtr, Expression as E, LettingArgument as Arg,
        Metadata, Moo, Name, Reference, ReturnType, SymbolTablePtr, Typeable,
        letting::Substitution,
        module::{Body, Definition, Kind, ResultBody},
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

type Bindings = Vec<(DeclarationPtr, E)>;

#[derive(Clone)]
struct Instance {
    body: DeclarationPtr,
    definitions: SymbolTablePtr,
    bindings: Bindings,
    exports: BTreeMap<Name, Item>,
    members: Rc<RefCell<BTreeMap<Name, DeclarationPtr>>>,
}

impl Instance {
    fn captures(&self, decision: &DeclarationPtr) -> bool {
        self.exports
            .values()
            .any(|item| matches!(item, Item::Module(child) if child.captures(decision)))
            || Body::call(&self.body, &self.bindings, Kind::Sat, String::new())
                .arguments
                .iter()
                .any(|a| matches!(a, Arg::Value(e) if e.uses_decision(decision)))
    }

    fn member(&self, name: &Name, arg: Arg, source: String) -> Item {
        let kind = match arg {
            Arg::Value(_) => Kind::Value,
            Arg::Domain(_) => Kind::Domain,
        };
        let mut members = self.members.borrow_mut();
        let decl = members.entry(name.clone()).or_insert_with(|| {
            Body::register(
                &self.definitions,
                SymbolTablePtr::new(),
                ResultBody::Member(arg),
            )
        });
        Body::call(decl, &self.bindings, kind, source)
            .into_argument()
            .into()
    }
}

impl From<Arg> for Item {
    fn from(arg: Arg) -> Self {
        match arg {
            Arg::Value(e) => Self::Value(e),
            Arg::Domain(d) => Self::Domain(d),
        }
    }
}

impl Item {
    // Compose the outer bindings with those of an exported module or
    // helper. A module-valued alias does not open the underlying body.
    fn bound(&self, outer: &Bindings) -> Self {
        let mut item = self.clone();
        if outer.is_empty() {
            return item;
        }
        let bindings = match &mut item {
            Item::Module(m) => &mut Rc::make_mut(m).bindings,
            Item::Template(t) => &mut Rc::make_mut(t).bindings,
            _ => return item,
        };
        let subst = Substitution::new(SymbolTablePtr::new(), outer);
        for (_, value) in bindings.iter_mut() {
            *value = subst.expression(value);
        }
        for (d, e) in outer {
            if !bindings.iter().any(|(b, _)| b == d) {
                bindings.push((d.clone(), e.clone()));
            }
        }
        item
    }
}

struct Source {
    text: String,
    tree: Tree,
    path: Option<PathBuf>,
}

#[derive(Clone)]
struct Template {
    definitions: SymbolTablePtr,
    bindings: Bindings,
    cache: Rc<application::Cache>,
    // A member may use arguments of its module, but may not expose a
    // local decision to a caller outside that module.
    private_decisions: Vec<DeclarationPtr>,
    name: Name,
    parameters: Vec<Name>,
    source: Rc<Source>,
    body: Range<usize>,
    symbols: SymbolTablePtr,
    members: super::members::Members,
    sites: super::sites::Sites,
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
    calls: Vec<(std::rc::Weak<application::Cache>, Name)>,
    checks: Rc<RefCell<Vec<E>>>,
    givens: BTreeMap<Name, DeclarationPtr>,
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

    /// Inherited modules remain visible but do not reserve local names.
    pub(super) fn child(
        &self,
        symbols: &Option<SymbolTablePtr>,
        outer: &Option<SymbolTablePtr>,
    ) -> Self {
        let mut scope = self.clone();
        scope.local.clear();
        // A comprehension can have several scopes between its body and
        // the enclosing model. Keep only modules visible through all of them.
        let mut current = symbols.clone();
        while let Some(table) = current.take() {
            if scope.names.is_empty() {
                break;
            }
            let symbols = table.read();
            scope.names.retain(|key, _| {
                symbols
                    .lookup_local(key)
                    .is_none_or(|d| matches!(&*d.kind(), DeclarationKind::Module(_)))
            });
            if Some(&table) == outer.as_ref() {
                break;
            }
            current.clone_from(symbols.parent());
        }
        scope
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
                && !e.any_expression(|e| {
                    matches!(e, E::Comprehension(_, c) if c.module_query)
                        || matches!(e, E::LettingApplication(_, call) if call.module.is_some())
                })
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
    if ctx.member(&key).is_some()
        || ctx.symbols.as_ref().is_some_and(|s| {
            s.read()
                .lookup_local(&key)
                .is_some_and(|d| !matches!(&*d.kind(), DeclarationKind::Module(_)))
        })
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

fn define(ctx: &mut ParseContext, key: Name, item: Item, source: String) {
    let specialisations = match &item {
        Item::Module(m) => m.definitions.clone(),
        Item::Template(t) => t.definitions.clone(),
        _ => conjure_cp_core::bug!("expected a module or a template"),
    };
    if let Some(table) = &ctx.symbols {
        let definition = Definition {
            source,
            specialisations,
        };
        table.write().insert(DeclarationPtr::new(
            key.clone(),
            DeclarationKind::Module(Moo::new(definition)),
        ));
    }
    ctx.modules.insert(key, item);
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
    let source_text = format!("letting {}", &ctx.source_code[node.byte_range()]);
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
            && super::keyword_checks::is_builtin_operator(&ctx.source_code[ident.byte_range()])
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
        let scope = ctx.modules.child(&ctx.symbols, &ctx.symbols);
        let mut sites = ctx.sites.module();
        for p in node.children_by_field_name("parameter", &mut node.walk()) {
            if let Some(param) = p.child_by_field_name("name") {
                sites.declare(name(ctx, param), param.start_position(), None);
            }
        }
        let symbols = ctx
            .symbols
            .as_ref()
            .map(SymbolTablePtr::detach)
            .unwrap_or_default();
        let template = Rc::new(Template {
            definitions: SymbolTablePtr::new(),
            cache: Default::default(),
            bindings: vec![],
            private_decisions: vec![],
            name: key.clone(),
            parameters,
            source,
            body: body.byte_range(),
            members: ctx.capture_members(&symbols),
            sites,
            symbols,
            scope,
        });
        if parameterised {
            ctx.sites.declare(key.clone(), ident.start_position(), None);
            define(ctx, key, Item::Template(template), source_text);
            return Ok(true);
        }
        apply(ctx, node, &template, vec![])?
    } else {
        resolve(ctx, bare(body))?
    };
    let Some(item) = item else { return Ok(true) };
    for ident in identifiers {
        ctx.sites
            .declare(name(ctx, ident), ident.start_position(), None);
    }
    for (i, key) in names.into_iter().enumerate() {
        match item.clone() {
            module @ Item::Module(_) if i == 0 => define(ctx, key, module, source_text.clone()),
            module @ Item::Module(_) => {
                ctx.members.hide(&key);
                ctx.modules.insert(key, module);
            }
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
                        return Ok(Some(item.bound(&instance.bindings)));
                    }
                    let body = Body::get(&instance.body);
                    if let Some(decl) = body.model().symbols().lookup_local(&key)
                        && !matches!(&*decl.kind(), DeclarationKind::Module(_))
                    {
                        let source = ctx.source_code[node.byte_range()].to_owned();
                        if let Some(d) = decl.as_domain_letting() {
                            return Ok(Some(instance.member(&key, Arg::Domain(d.clone()), source)));
                        }
                        if let Some(ty) = decl.as_enumerated_type() {
                            return Ok(Some(instance.member(
                                &key,
                                Arg::Domain(ty.to_domain()),
                                source,
                            )));
                        }
                        if let Some(e) = decl.as_value_letting()
                            && e.decision_dependency().is_none()
                        {
                            return Ok(Some(instance.member(&key, Arg::Value(e.clone()), source)));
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
                let kind = match mode {
                    "sat" => Kind::Sat,
                    "count" => Kind::Count,
                    "all" => Kind::All,
                    _ => {
                        return error(
                            ctx,
                            node,
                            "Expected sat, count or all as the second argument of solve",
                        );
                    }
                };
                let path = ctx.source_code[arg.byte_range()].to_owned();
                let mut call = Body::call(&module.body, &module.bindings, kind, path);
                let pos = node.start_position();
                if let Some(op) = &mut call.module {
                    op.site = Some(conjure_cp_core::ast::module::Site {
                        file: ctx.modules.source.as_ref().and_then(|s| s.path.clone()),
                        line: pos.row + 1,
                        column: pos.column + 1,
                    });
                }
                return Ok(Some(call.into_argument().into()));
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
    if let Some(instance) = module(ctx, target)? {
        ctx.sites.declare(key.clone(), ident.start_position(), None);
        let path = ctx.source_code[target.byte_range()].to_owned();
        let call = |kind| Body::call(&instance.body, &instance.bindings, kind, path.clone());
        let Arg::Domain(domain) = call(Kind::ChoiceDomain).into_argument() else {
            conjure_cp_core::bug!("a choice must have a domain")
        };
        let decl = if &ctx.source_code[keyword.byte_range()] == "findAux" {
            DeclarationPtr::new_find_auxiliary(key, domain)
        } else {
            DeclarationPtr::new_find(key, domain)
        };
        model.add_symbol(decl.clone());
        let mut test = call(Kind::Choice);
        test.arguments.push(Arg::Value(Reference::new(decl).into()));
        model.add_constraint(E::LettingApplication(Metadata::new(), Moo::new(test)));
    }
    Ok(())
}
