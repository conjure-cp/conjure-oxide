//! Declaration sites serve both editor links and opt-in shadow warnings.
//! Child scopes inherit the visible sites. Their declarations never leak
//! into sibling arms, enclosing comprehensions or a module's callers.

use super::ParseContext;
use crate::diagnostics::source_map::SpanId;
use conjure_cp_core::Model;
use conjure_cp_core::ast::{Name, SourceLocation};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use tree_sitter::Point;

#[derive(Clone)]
struct Site {
    location: SourceLocation,
    span: Option<SpanId>,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Shadow {
    at: SourceLocation,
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
    warnings: Option<Rc<RefCell<BTreeSet<Shadow>>>>,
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
    pub fn module(&self) -> Self {
        if self.warnings.is_none() {
            return Self::default();
        }
        let mut inner = self.clone();
        for site in Rc::make_mut(&mut inner.visible).values_mut() {
            site.span = None;
        }
        inner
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
            warnings.borrow_mut().insert(Shadow {
                at: location.clone(),
                name: name.clone(),
                previous: previous.location.clone(),
            });
        }
        visible.insert(name, Site { location, span });
    }

    /// Report shadows once and keep source positions for parameter files.
    pub fn finish(&self, model: &mut Model) {
        let Some(warnings) = &self.warnings else {
            return;
        };
        for Shadow { at, name, previous } in warnings.borrow().iter() {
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
