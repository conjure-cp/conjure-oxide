//! Declaration sites serve both editor links and opt-in shadow warnings.
//! Child scopes inherit the visible sites. Their declarations never leak
//! into sibling arms, enclosing comprehensions or a module's callers.

use super::{ParseContext, util::named_children};
use crate::diagnostics::source_map::SpanId;
use conjure_cp_core::Model;
use conjure_cp_core::ast::{Name, SourceLocation};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use tree_sitter::{Node, Point};

#[derive(Clone)]
struct Site {
    location: SourceLocation,
    span: Option<SpanId>,
}

type Warnings = Rc<RefCell<BTreeMap<SourceLocation, Shadow>>>;

struct Shadow {
    name: Name,
    previous: SourceLocation,
}

/// Visible source declarations and the warnings shared by nested scopes.
#[derive(Clone, Default)]
pub(super) struct Sites {
    visible: Rc<BTreeMap<Name, Site>>,
    file: Arc<str>,
    // A module can be checked for more than one argument type. Report
    // each source declaration once, in file order, across all checks.
    warnings: Option<Warnings>,
}

fn file_name(path: Option<&Path>) -> Arc<str> {
    path.map_or_else(|| "<input>".into(), |p| p.to_string_lossy().into())
}

impl Sites {
    /// Start a new set of warnings, retaining any inherited declarations.
    pub fn enable_warnings(&mut self, path: Option<&Path>) {
        self.file = file_name(path);
        self.warnings = Some(Default::default());
    }

    /// Parameter files inherit constructors, fields and enum names. A
    /// parameter assignment itself is not a new binding of the given.
    pub fn inherit(&mut self, name: &Name, location: &SourceLocation) {
        Rc::make_mut(&mut self.visible).insert(
            name.clone(),
            Site {
                location: location.clone(),
                span: None,
            },
        );
    }

    /// An import has its own file and no names from the importing scope.
    pub fn import(&self, path: Option<&Path>) -> Self {
        Self {
            visible: Default::default(),
            file: file_name(path),
            warnings: self.warnings.clone(),
        }
    }

    /// Span IDs only apply to the source map that allocated them.
    /// Keep the file positions when checking a module in a fresh map.
    pub fn module(&self, source: &str, declaration: Node) -> Self {
        if self.warnings.is_none() {
            return Self::default();
        }
        let mut header = ModuleDeclarations::new(self, source);
        for site in Rc::make_mut(&mut header.sites.visible).values_mut() {
            site.span = None;
        }
        header.parameters(declaration);
        header.sites
    }

    /// A parameterised module might never be applied. Its explicit
    /// declarations are known without checking any expressions or expanding
    /// the module. Pattern bindings are resolved when checking the body.
    pub fn check_module(&self, source: &str, body: Node) {
        if self.warnings.is_none() {
            return;
        }
        let mut scope = ModuleDeclarations::new(self, source);
        for statement in named_children(&body) {
            match statement.kind() {
                "choice_statement" | "import_statement" => scope.name(statement),
                "find_statement" | "given_statement" | "letting_statement" => {
                    for decl in named_children(&statement) {
                        scope.declaration(decl);
                    }
                }
                _ => {}
            }
        }
    }

    /// Record the binding after the duplicate checks for its scope.
    pub fn declare(&mut self, name: Name, at: Point, span: Option<SpanId>) {
        let location = SourceLocation {
            file: self.file.clone(),
            line: at.row + 1,
            column: at.column + 1,
        };
        let visible = Rc::make_mut(&mut self.visible);
        if let Some(warnings) = &self.warnings
            && let Some(previous) = visible.get(&name)
            && previous.location != location
        {
            warnings.borrow_mut().insert(
                location.clone(),
                Shadow {
                    name: name.clone(),
                    previous: previous.location.clone(),
                },
            );
        }
        visible.insert(name, Site { location, span });
    }

    /// Report shadows once and keep source positions for parameter files.
    pub fn finish(&self, model: &mut Model) {
        let Some(warnings) = &self.warnings else {
            return;
        };
        for (at, Shadow { name, previous }) in warnings.borrow().iter() {
            tracing::warn!(target: "conjure::parser",
                "{at}: '{name}' shadows the declaration at {previous}"
            );
        }
        model.symbols_mut().declaration_locations = Some(Arc::new(
            self.visible
                .iter()
                .map(|(name, site)| (name.clone(), site.location.clone()))
                .collect(),
        ));
    }
}

/// Only declaration headers are unambiguous before a module has arguments.
struct ModuleDeclarations<'a> {
    source: &'a str,
    sites: Sites,
    local: BTreeSet<Name>,
}

impl<'a> ModuleDeclarations<'a> {
    fn new(outer: &Sites, source: &'a str) -> Self {
        Self {
            source,
            sites: outer.clone(),
            local: BTreeSet::new(),
        }
    }

    fn bind(&mut self, ident: Node) {
        let name = Name::user(&self.source[ident.byte_range()]);
        // Multiple declarations of the same type in this scope do not shadow.
        if self.local.insert(name.clone()) {
            self.sites.declare(name, ident.start_position(), None);
        }
    }

    fn name(&mut self, decl: Node) {
        if let Some(ident) = decl.child_by_field_name("name") {
            self.bind(ident);
        }
    }

    fn domain(&mut self, node: Node) {
        match node.kind() {
            "name_domain_pair" | "annotation_name_domain_pair" | "unit_variant" => self.name(node),
            "domain" | "annotation_domain" | "index_domain_list" | "relation_domain_list" => {}
            kind if kind.ends_with("_domain") => {}
            _ => return,
        }
        for child in named_children(&node) {
            self.domain(child);
        }
    }

    fn parameters(&mut self, decl: Node) {
        for p in decl.children_by_field_name("parameter", &mut decl.walk()) {
            self.name(p);
            if let Some(d) = p.child_by_field_name("annotation") {
                self.domain(d);
            }
        }
        if let Some(d) = decl.child_by_field_name("annotation") {
            self.domain(d);
        }
    }

    fn declaration(&mut self, decl: Node) {
        if decl.kind() == "parameterised_letting" {
            let mut formals = Self::new(&self.sites, self.source);
            formals.parameters(decl);
            if let Some(body) = decl.child_by_field_name("body") {
                if body.kind() == "module_literal" {
                    formals.sites.check_module(self.source, body);
                } else if body.kind() == "domain" {
                    self.domain(body);
                }
            }
            self.name(decl);
            return;
        }
        if let Some(domain) = decl.child_by_field_name("domain") {
            self.domain(domain);
        }
        if let Some(body) = decl.child_by_field_name("expr_or_domain") {
            match body.kind() {
                "module_literal" => self.sites.check_module(self.source, body),
                "domain" => self.domain(body),
                "enum_type_declaration" => self.list(body, "members"),
                _ => {}
            }
        }
        self.list(decl, "variables");
        self.list(decl, "variable_list");
    }

    fn list(&mut self, node: Node, field: &str) {
        if let Some(list) = node.child_by_field_name(field) {
            for ident in named_children(&list).filter(|n| n.kind() == "identifier") {
                self.bind(ident);
            }
        }
    }
}

impl ParseContext<'_> {
    /// Remember a binding for warnings and for editor links in this source map.
    pub fn save_decl_span(&mut self, name: Name, span: SpanId) {
        let start = self.source_map.spans[span as usize].start_point;
        let at = Point::new(start.line as usize, start.character as usize);
        self.sites.declare(name, at, Some(span));
    }

    /// Find the visible declaration in this source map.
    pub fn lookup_decl_span(&self, name: &Name) -> Option<SpanId> {
        self.sites.visible.get(name)?.span
    }

    /// Report a one-based line for a previous declaration.
    pub fn lookup_decl_line(&self, name: &Name) -> Option<u32> {
        let span = self.lookup_decl_span(name)?;
        Some(self.source_map.spans.get(span as usize)?.start_point.line + 1)
    }
}
