//! Imports have independent scopes. Only the files on the current path
//! participate in cycle detection. Parse a shared dependency once.

use super::{
    BTreeMap, E, FatalParseError, Item, Metadata, Model, Moo, Name, Node, ParseContext, PathBuf,
    Rc, RefCell, Reference, Scope, Source, SymbolTablePtr, Template, Typeable, WalkDFS, apply,
    error, get_tree, name, named_children,
};
use crate::parser::atom::type_accepts;
use conjure_cp_core::ast::{AbstractLiteral, Field, ReturnType};
use std::path::Path;

#[derive(Clone, Default)]
pub(super) struct Files(Rc<RefCell<BTreeMap<PathBuf, Rc<Source>>>>);

impl Files {
    fn load(
        &self,
        from: &Source,
        node: Node,
        stack: &mut Vec<PathBuf>,
    ) -> Result<Rc<Source>, String> {
        let base = from
            .path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new("."));
        let path = base.join(from.text[node.byte_range()].trim_matches('"'));
        let file = path
            .canonicalize()
            .map_err(|e| format!("Cannot import {}: {e}", path.display()))?;
        if let Some(src) = self.0.borrow().get(&file) {
            return Ok(src.clone());
        }
        if stack.contains(&file) {
            let cycle = stack
                .iter()
                .chain([&file])
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!("Circular import: {cycle}"));
        }
        let text = std::fs::read_to_string(&file)
            .map_err(|e| format!("Cannot import {}: {e}", file.display()))?;
        let (tree, text) =
            get_tree(&text).ok_or_else(|| format!("Cannot parse {}", file.display()))?;
        let source = Rc::new(Source {
            text,
            tree,
            path: Some(file.clone()),
        });
        let root = source.tree.root_node();
        if root.has_error() {
            return Err(format!("Syntax error in {}", file.display()));
        }
        stack.push(file.clone());
        // Resolve these even if nobody applies the parameterised import.
        for child in WalkDFS::new(&root) {
            match child.kind() {
                "dominance_relation" => {
                    return Err(format!(
                        "Dominance relations are not supported in modules ({}:{})",
                        file.display(),
                        child.start_position().row + 1
                    ));
                }
                "import_path" => {
                    self.load(&source, child, stack).map_err(|e| {
                        format!("{}:{}: {e}", file.display(), child.start_position().row + 1)
                    })?;
                }
                _ => {}
            }
        }
        stack.pop();
        self.0.borrow_mut().insert(file, source.clone());
        Ok(source)
    }
}

// An imported given has a domain constraint as well as a type. Check
// bounds on the requested fields without changing the caller's record.
fn domain_input(value: E, expected: &ReturnType, actual: &ReturnType) -> Option<E> {
    if type_accepts(expected, actual) {
        return Some(value);
    }
    let (ReturnType::Record(required), ReturnType::Record(supplied)) = (expected, actual) else {
        return None;
    };
    let record = Moo::new(value);
    let mut fields = Vec::new();
    for field in required {
        let actual = supplied.iter().find(|f| f.name == field.name)?;
        let projection = E::RecordField(Metadata::new(), record.clone(), field.name.clone());
        fields.push(Field {
            name: field.name.clone(),
            value: domain_input(projection, &field.value, &actual.value)?,
        });
    }
    Some(E::AbstractLiteral(
        Metadata::new(),
        AbstractLiteral::Record(fields),
    ))
}

pub(in crate::parser) fn given(
    ctx: &mut ParseContext,
    node: Node,
    model: &mut Model,
) -> Result<(), FatalParseError> {
    for decl in named_children(&node).filter(|n| !n.is_extra()) {
        let (Some(vars), Some(domain)) = (
            decl.child_by_field_name("variables"),
            decl.child_by_field_name("domain"),
        ) else {
            error::<()>(ctx, decl, "Imported enumerations must have fixed members")?;
            continue;
        };
        let Some(d) = crate::parser::domain::declared_domain(ctx, domain)? else {
            continue;
        };
        for var in named_children(&vars) {
            let key = name(ctx, var);
            let Some(input) = ctx.modules.givens.remove(&key) else {
                error::<()>(ctx, var, format!("Missing value for given '{key}'"))?;
                continue;
            };
            let e = E::from(Reference::new(input.clone()));
            let Some(e) = e
                .try_return_type()
                .and_then(|ty| domain_input(e, &d.return_type(), &ty))
            else {
                error::<()>(
                    ctx,
                    var,
                    format!("Type error for '{key}': expected {}", d.return_type()),
                )?;
                continue;
            };
            ctx.sites.declare(key, var.start_position(), None);
            model.add_constraint(E::InDomain(Metadata::new(), Moo::new(e), d.clone()));
            // Givens are inputs, never fields of a solution.
            if let Some(parent) = model.symbols().parent() {
                parent.write().insert(input);
            }
        }
    }
    Ok(())
}

pub(in crate::parser) fn import(ctx: &mut ParseContext, node: Node) -> Result<(), FatalParseError> {
    let (Some(path), Some(alias)) = (
        node.child_by_field_name("path"),
        node.child_by_field_name("name"),
    ) else {
        return Ok(());
    };
    let key = name(ctx, alias);
    if ctx.is_declared(&key) {
        error::<()>(ctx, alias, format!("'{key}' is already declared"))?;
        return Ok(());
    }
    let Some(current) = ctx.modules.source.as_ref() else {
        return Ok(());
    };
    let mut stack = current
        .path
        .as_ref()
        .and_then(|path| path.canonicalize().ok())
        .into_iter()
        .collect();
    let source = match ctx.modules.files.load(current, path, &mut stack) {
        Ok(source) => source,
        Err(message) => {
            error::<()>(ctx, node, message)?;
            return Ok(());
        }
    };
    let text = &source.text;
    let root = source.tree.root_node();
    let mut parameters = vec![];
    for given in named_children(&root).filter(|n| n.kind() == "given_statement") {
        for variables in named_children(&given).filter_map(|d| d.child_by_field_name("variables")) {
            for var in named_children(&variables) {
                parameters.push(Name::user(&text[var.byte_range()]));
            }
        }
    }
    let body = root.byte_range();
    let sites = ctx.sites.import(source.path.as_deref());
    if !parameters.is_empty() {
        sites.check_module(text, root);
    }
    let t = Rc::new(Template {
        definitions: SymbolTablePtr::new(),
        bindings: vec![],
        cache: Default::default(),
        private_decisions: vec![],
        name: key.clone(),
        parameters,
        source,
        body,
        symbols: SymbolTablePtr::new(),
        members: Default::default(),
        sites,
        scope: Scope {
            files: ctx.modules.files.clone(),
            ..Default::default()
        },
    });
    let item = if t.parameters.is_empty() {
        apply(ctx, node, &t, vec![])?
    } else {
        Some(Item::Template(t))
    };
    if let Some(item) = item {
        ctx.sites.declare(key.clone(), alias.start_position(), None);
        ctx.modules.private.insert(key.clone());
        super::define(ctx, key, item, ctx.source_code[node.byte_range()].into());
    }
    Ok(())
}
