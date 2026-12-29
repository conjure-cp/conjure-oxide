//! Specialise a definition with arguments resolved in its caller.

use super::{
    BTreeMap, DeclarationPtr, E, Instance, Item, Metadata, Model, Moo, Node, ParseContext, Parsed,
    Rc, Substitution, SymbolTablePtr, Template, Typeable, argument, error, parse_domain,
    statements,
};

pub(super) fn apply(
    ctx: &mut ParseContext,
    site: Node,
    t: &Rc<Template>,
    args: Vec<Item>,
) -> Parsed<Item> {
    let id = Rc::downgrade(t);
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
    scope.source = Some(t.source.clone());
    scope.calls.clone_from(&ctx.modules.calls);
    scope.calls.push((id, call));
    scope.checks = Default::default();
    scope.local.clear();
    scope.private.clear();
    let parameters = SymbolTablePtr::with_parent(t.symbols.clone());
    for (param, arg) in t.parameters.iter().zip(args) {
        scope.names.remove(param);
        match arg {
            Item::Value(e) if imported => {
                scope.givens.insert(param.clone(), e);
            }
            Item::Value(e) => {
                parameters
                    .write()
                    .insert(DeclarationPtr::new_value_letting(param.clone(), e));
            }
            Item::Domain(d) => {
                parameters
                    .write()
                    .insert(DeclarationPtr::new_domain_letting(param.clone(), d));
            }
            other => {
                scope.names.insert(param.clone(), other);
            }
        }
    }
    let mut errors = vec![];
    let mut map = Default::default();
    let mut spans = Default::default();
    let mut inner = ParseContext::new(
        &t.source.text,
        &root,
        Some(parameters.clone()),
        &mut errors,
        &mut map,
        &mut spans,
    );
    inner.modules = scope;
    if !imported && let Some(declaration) = body.parent() {
        for (p, key) in declaration
            .children_by_field_name("parameter", &mut declaration.walk())
            .zip(&t.parameters)
        {
            if let Some(annotation) = p.child_by_field_name("annotation")
                && let Some(d) = parse_domain(&mut inner, annotation)?
            {
                let binding = parameters.read().lookup_local(key);
                if binding
                    .as_ref()
                    .and_then(|b| b.as_value_letting().and_then(|v| v.try_return_type()))
                    != Some(d.return_type())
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
    let subst = Substitution::new(ctx.symbols.clone().unwrap_or_default(), &[]);
    let result = if imported || body.kind() == "module_literal" {
        let mut model = Model::new_in_parent_scope(parameters);
        inner.symbols = Some(model.symbols_ptr_unchecked().clone());
        inner.modules.nested = true;
        statements(&mut inner, body, &mut model)?;
        if inner.errors.is_empty()
            && let Err(e) = conjure_cp_core::domain_tightening::bound_module_decisions(&mut model)
        {
            return error(ctx, site, format!("In '{}': {e}", t.name));
        }
        for condition in model.take_instantiation_conditions() {
            ctx.modules
                .checks
                .borrow_mut()
                .push(subst.expression(&condition));
        }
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
        Some(Item::Module(Rc::new(Instance { model, exports })))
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
            if value.try_return_type() != Some(d.return_type()) {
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
        ctx.modules.checks.borrow_mut().extend(
            inner
                .modules
                .take_checks()
                .iter()
                .map(|e| subst.expression(e)),
        );
        result.map(|item| match item {
            Item::Value(e) => Item::Value(subst.expression(&e)),
            Item::Domain(d) => Item::Domain(subst.domain(&d)),
            other => other,
        })
    };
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
    Ok(result)
}
