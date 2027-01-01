//! Check a definition once per signature in its lexical scope. Bind the
//! free values at each occurrence without expanding its solution queries.

use super::{
    Arg, BTreeMap, Bindings, Body, DeclarationKind, DeclarationPtr, E, Instance, Item, Kind,
    Metadata, Model, Moo, Node, ParseContext, Parsed, Rc, RefCell, ResultBody, ReturnType,
    Substitution, SymbolTablePtr, Template, Typeable, argument, error, parse_domain, statements,
};
use conjure_cp_core::ast::{Domain, Range, letting::types::Kind as ParameterKind};

#[derive(Default)]
pub(super) struct Cache(RefCell<Vec<(Vec<Shape>, Rc<Checked>)>>);

// A solution record can depend on the category of an argument. Structured
// values and domains may also determine axes, labels and integer bounds.
#[derive(PartialEq, Eq)]
enum Shape {
    Scalar(ReturnType, bool),
    Exact(Arg),
    Module(DeclarationPtr, Bindings),
}

impl Shape {
    fn of(item: &Item) -> Self {
        match item {
            Item::Module(m) => Self::Module(m.body.clone(), m.bindings.clone()),
            Item::Value(e) => match e.try_return_type() {
                Some(ty @ (ReturnType::Int | ReturnType::Bool)) => {
                    Self::Scalar(ty, e.decision_dependency().is_some())
                }
                _ => Self::Exact(Arg::Value(e.clone())),
            },
            Item::Domain(d) => Self::Exact(Arg::Domain(d.clone())),
            Item::Template(_) => conjure_cp_core::bug!("expected a fully applied argument"),
        }
    }
}

struct Checked {
    formals: Vec<(usize, DeclarationPtr)>,
    checks: Vec<E>,
    result: ResultItem,
}

enum ResultItem {
    Module(Item),
    Member(DeclarationPtr, Kind),
}

pub(super) fn apply(
    ctx: &mut ParseContext,
    site: Node,
    t: &Rc<Template>,
    args: Vec<Item>,
) -> Parsed<Item> {
    let id = Rc::downgrade(&t.cache);
    let call = if site.kind() == "apply_expr" {
        super::name(ctx, site)
    } else {
        t.name.clone()
    };
    if ctx.modules.calls.iter().any(|(other, _)| other.ptr_eq(&id)) {
        let mut path = ctx
            .modules
            .calls
            .iter()
            .map(|(_, n)| n.to_string())
            .collect::<Vec<_>>();
        path.push(call.to_string());
        return error(
            ctx,
            site,
            format!(
                "Recursive application of '{}': {}",
                t.name,
                path.join(" -> ")
            ),
        );
    }
    let mut signature: Vec<_> = args.iter().map(Shape::of).collect();
    let existing = t
        .cache
        .0
        .borrow()
        .iter()
        .find(|(types, _)| types.iter().zip(&signature).zip(&args).all(|((cached, actual), item)| {
            cached == actual || matches!((cached,item), (Shape::Exact(Arg::Value(a)),Item::Value(b)) if a == b)
        }))
        .map(|(_, checked)| checked.clone());
    let checked = if let Some(checked) = existing {
        checked
    } else {
        let Some(body) = check(ctx, site, t, &args, &mut signature, call)? else {
            return Ok(None);
        };
        let checked = Rc::new(body);
        t.cache.0.borrow_mut().push((signature, checked.clone()));
        checked
    };
    let mut bindings = t.bindings.clone();
    for (i, formal) in &checked.formals {
        let Item::Value(e) = &args[*i] else {
            conjure_cp_core::bug!("expected a value argument for a scalar formal")
        };
        bindings.push((formal.clone(), e.clone()));
    }
    let subst = Substitution::new(ctx.symbols.clone().unwrap_or_default(), &bindings);
    for condition in &checked.checks {
        let check = subst.expression(condition);
        let mut checks = ctx.modules.checks.borrow_mut();
        if !checks.contains(&check) {
            checks.push(check);
        }
    }
    let result = match &checked.result {
        ResultItem::Module(item) => item.bound(&bindings),
        ResultItem::Member(callee, kind) => {
            let path = ctx.source_code[site.byte_range()].into();
            Body::call(callee, &bindings, *kind, path)
                .into_argument()
                .into()
        }
    };
    Ok(Some(result))
}

fn check(
    ctx: &mut ParseContext,
    site: Node,
    t: &Template,
    args: &[Item],
    signature: &mut [Shape],
    call: super::Name,
) -> Parsed<Checked> {
    let root = t.source.tree.root_node();
    let Some(mut body) = root.named_descendant_for_byte_range(t.body.start, t.body.end) else {
        return error(ctx, site, "Missing module body");
    };
    // A wrapper such as bool_expr may cover exactly the same bytes as its child.
    while let Some(parent) = body.parent()
        && parent.byte_range() == t.body
    {
        body = parent;
    }
    let imported = body.kind() == "program";
    let mut scope = t.scope.clone();
    let mut members = t.members.clone();
    scope.source = Some(t.source.clone());
    scope.calls.clone_from(&ctx.modules.calls);
    scope.calls.push((Rc::downgrade(&t.cache), call.clone()));
    scope.checks = Default::default();
    scope.local.clear();
    scope.private.clear();
    let parameters = SymbolTablePtr::with_parent(t.symbols.clone());
    let mut formals = vec![];
    for (i, (param, arg)) in t.parameters.iter().zip(args).enumerate() {
        scope.names.remove(param);
        let input = match &signature[i] {
            Shape::Scalar(ty, decision) => {
                let d = if *decision {
                    // A decision-category formal lives outside the problem.
                    // It affects visibility, never the local search space.
                    let domain = if *ty == ReturnType::Bool {
                        Domain::bool()
                    } else {
                        Domain::int_ground(vec![Range::Unbounded])
                    };
                    DeclarationPtr::new_find(param.clone(), domain)
                } else {
                    DeclarationPtr::new(
                        param.clone(),
                        DeclarationKind::LettingParameter(ty.clone(), Some(ParameterKind::Value)),
                    )
                };
                formals.push((i, d.clone()));
                d
            }
            Shape::Exact(Arg::Value(e)) => {
                DeclarationPtr::new_value_letting(param.clone(), e.clone())
            }
            Shape::Exact(Arg::Domain(d)) => {
                DeclarationPtr::new_domain_letting(param.clone(), d.clone())
            }
            Shape::Module(..) => {
                members.hide(param);
                scope.insert(param.clone(), arg.clone());
                continue;
            }
        };
        if imported && matches!(arg, Item::Value(..)) {
            scope.givens.insert(param.clone(), input);
        } else {
            parameters.write().insert(input);
        }
    }
    let mut errors = vec![];
    let mut map = Default::default();
    let mut inner = ParseContext::new(
        &t.source.text,
        &root,
        Some(parameters.clone()),
        &mut errors,
        &mut map,
    );
    inner.members = members;
    inner.sites = t.sites.clone();
    inner.modules = scope;
    if !imported && let Some(declaration) = body.parent() {
        for (p, key) in declaration
            .children_by_field_name("parameter", &mut declaration.walk())
            .zip(&t.parameters)
        {
            if let Some(annotation) = p.child_by_field_name("annotation")
                && let Some(d) = crate::parser::domain::declared_domain(&mut inner, annotation)?
            {
                let binding = parameters.read().lookup_local(key);
                if binding
                    .as_ref()
                    .filter(|b| b.as_domain_letting().is_none())
                    .is_none_or(|b| {
                        !crate::parser::atom::accepts_parameter(d.return_type(), b.return_type())
                    })
                {
                    return error(
                        ctx,
                        site,
                        format!(
                            "Type error in argument '{key}' of '{}': expected {}",
                            t.name,
                            d.return_type()
                        ),
                    );
                }
            }
        }
    }
    let checks;
    let result = if imported || body.kind() == "module_literal" {
        let mut model = Model::new_in_parent_scope(parameters.clone());
        inner.symbols = Some(model.symbols_ptr_unchecked().clone());
        inner.modules.local.clear();
        inner.modules.nested = true;
        statements(&mut inner, body, &mut model)?;
        if inner.errors.is_empty()
            && let Err(e) = conjure_cp_core::domain_tightening::bound_module_decisions(&mut model)
        {
            // Proving a bound such as x <= n for an open range can
            // require the actual n. Only specialise those problems by
            // value, without evaluating any nested calls here.
            let mut retry = false;
            for (i, _) in formals {
                if let Item::Value(v) = &args[i]
                    && !v.depends_on_application()
                {
                    signature[i] = Shape::Exact(Arg::Value(v.clone()));
                    retry = true;
                }
            }
            if retry {
                return check(ctx, site, t, args, signature, call);
            }
            return error(ctx, site, format!("In '{}': {e}", t.name));
        }
        checks = model.take_instantiation_conditions();
        let mut exports = BTreeMap::new();
        for key in inner.modules.local.difference(&inner.modules.private) {
            if let Some(item) = inner.modules.names.get(key) {
                if let Item::Module(nested) = item
                    && model
                        .symbols()
                        .iter_local()
                        .any(|(_, d)| d.as_find().is_some() && nested.captures(d))
                {
                    continue;
                }
                let mut exported = item.clone();
                if let Item::Template(t) = &mut exported {
                    Rc::make_mut(t).private_decisions.extend(
                        model
                            .symbols()
                            .iter_local()
                            .filter(|(_, d)| d.as_find().is_some())
                            .map(|(_, d)| d.clone()),
                    );
                }
                exports.insert(key.clone(), exported);
            }
        }
        let body = Body::register(
            &t.definitions,
            parameters.clone(),
            ResultBody::Model(Box::new(model)),
        );
        Some(Item::Module(Rc::new(Instance {
            body,
            definitions: t.definitions.clone(),
            bindings: vec![],
            exports,
            members: Default::default(),
        })))
    } else {
        let mut result = if body.kind() == "domain" {
            parse_domain(&mut inner, body)?.map(Item::Domain)
        } else {
            argument(&mut inner, body)?
        };
        if let Some(decl) = body.parent()
            && let Some(annotation) = decl.child_by_field_name("annotation")
            && let Some(d) = parse_domain(&mut inner, annotation)?
        {
            let Some(Item::Value(value)) = result else {
                return error(ctx, site, "Only a value can have a result annotation");
            };
            if value
                .try_return_type()
                .is_none_or(|ty| !crate::parser::atom::type_accepts(&d.return_type(), &ty))
            {
                return error(
                    ctx,
                    site,
                    format!(
                        "Type error in result of '{}': expected {}",
                        t.name,
                        d.return_type()
                    ),
                );
            }
            result = Some(Item::Value(
                if decl
                    .child_by_field_name("operator")
                    .is_some_and(|op| op.kind() == ":")
                {
                    E::DomainAnnotation(Metadata::new(), Moo::new(value), d)
                } else {
                    E::TypeAnnotation(Metadata::new(), Moo::new(value), d)
                },
            ));
        }
        checks = inner.modules.take_checks();
        result
    };
    *parameters.write().parent_mut_unchecked() = None;
    if !errors.is_empty() {
        for err in errors {
            let file = t
                .source
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| t.name.to_string());
            let line = err.range.map(|r| r.start_point.row + 1).unwrap_or(1);
            error::<()>(
                ctx,
                site,
                format!("In '{}' ({file}:{line}): {}", t.name, err.msg),
            )?;
        }
        return Ok(None);
    }
    if let Some(item) = &result
        && t.private_decisions.iter().any(|d| match item {
            Item::Module(m) => m.captures(d),
            Item::Value(e) => e.uses_decision(d),
            Item::Domain(dom) => dom.uses_decision(d),
            Item::Template(_) => false,
        })
    {
        return error(
            ctx,
            site,
            format!("Module member '{}' depends on a private decision", t.name),
        );
    }
    let Some(result) = result else {
        return Ok(None);
    };
    let member = |arg, kind| {
        ResultItem::Member(
            Body::register(&t.definitions, parameters.clone(), ResultBody::Member(arg)),
            kind,
        )
    };
    let result = match result {
        item @ Item::Module(_) => ResultItem::Module(item),
        Item::Value(e) => member(Arg::Value(e), Kind::Value),
        Item::Domain(d) => member(Arg::Domain(d), Kind::Domain),
        Item::Template(_) => {
            return error(ctx, site, "A parameterised letting must be fully applied");
        }
    };
    Ok(Some(Checked {
        formals,
        checks,
        result,
    }))
}
