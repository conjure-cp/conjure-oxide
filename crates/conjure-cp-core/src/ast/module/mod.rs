//! Checked, open module bodies and their applications.
//!
//! A definition owns its specialisations. An occurrence carries a reference
//! to one body and the operands captured from its caller, like an ordinary
//! parameterised letting. In particular there are no solution generators
//! until a consumer actually opens a query.

mod lower;
mod problem;
pub use problem::{Projection, QueryResolver, with_query_resolver};

use super::{
    DeclarationKind, DeclarationPtr, DomainPtr, Expression as E, LettingApplication,
    LettingArgument as Arg, Model, Moo, Objective, Reference, ReturnType, SymbolTablePtr, Typeable,
    letting::Substitution,
    serde::{HasId, ObjId, PtrAsInner},
};
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use std::fmt::{self, Display, Formatter};

/// Location of the `solve` keyword, before any expansion or substitution.
/// Two identical queries on one line can have different refinements.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Site {
    pub file: Option<std::path::PathBuf>,
    pub line: usize,
    pub column: usize,
}

impl Display for Site {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{}:", file.display())?;
        }
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// A source declaration. Different applications can need different checked
/// bodies, for example when a parameter changes a member's category.
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Definition {
    /// A definition with unbound module parameters need not have a
    /// specialisation at all. Retain its original syntax for display.
    pub source: String,
    /// Private to this declaration, never part of the outer search.
    #[serde_as(as = "PtrAsInner")]
    pub specialisations: SymbolTablePtr,
}

/// Checked in the definition scope. Free references are recorded once,
/// before simplification, in a stable order.
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Body {
    #[serde_as(as = "PtrAsInner")]
    pub(crate) parameters: SymbolTablePtr,
    pub(crate) inputs: Vec<Reference>,
    pub(crate) result: ResultBody,
}

/// A local problem, or the checked expression/domain of a member or helper.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResultBody {
    Model(Box<Model>),
    Member(Arg),
}

/// The operation requested at one occurrence of a module.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Operation {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<Site>,
    /// Spelling of the module path or member application at the call site.
    /// Expansion uses resolved declarations, never this string.
    pub source: String,
}

/// A choice needs a declaration and a constraint. Its domain can be
/// inspected independently of the constraints defining feasible solutions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Sat,
    Count,
    All,
    ChoiceDomain,
    Choice,
    Value,
    Domain,
}

impl Kind {
    /// Whether this operation requests a solution summary.
    pub fn is_query(self) -> bool {
        matches!(self, Self::Sat | Self::Count | Self::All)
    }

    /// Whether this operation occurs in a domain position.
    pub fn is_domain(self) -> bool {
        matches!(self, Self::ChoiceDomain | Self::Domain)
    }
}

impl Display for Operation {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let path = &self.source;
        match self.kind {
            Kind::Sat => write!(f, "solve({path}, sat)"),
            Kind::Count => write!(f, "solve({path}, count)"),
            Kind::All => write!(f, "solve({path}, all)"),
            _ => f.write_str(path),
        }
    }
}

impl Body {
    /// Register a checked body outside the caller's symbol table.
    pub fn register(
        definitions: &SymbolTablePtr,
        parameters: SymbolTablePtr,
        result: ResultBody,
    ) -> DeclarationPtr {
        let mut inputs = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        // Only the free values are arguments. In particular members are
        // allowed to follow a chain of aliases without drawing in unrelated
        // constraints or local decisions from the rest of the module.
        fn visit(
            arg: Arg,
            seen: &mut std::collections::BTreeSet<ObjId>,
            inputs: &mut Vec<Reference>,
        ) {
            for r in arg.dependencies() {
                let d = r.ptr();
                if !seen.insert(d.id()) {
                    continue;
                }
                if let Some(value) = d.as_value_letting() {
                    visit(Arg::Value(value.clone()), seen, inputs);
                } else if let Some(domain) = d.as_domain_letting() {
                    visit(Arg::Domain(domain.clone()), seen, inputs);
                } else {
                    inputs.push(r);
                }
            }
        }
        match &result {
            ResultBody::Member(arg) => visit(arg.clone(), &mut seen, &mut inputs),
            ResultBody::Model(model) => {
                for (_, decl) in model.symbols().iter_local() {
                    if decl.as_find().is_some() {
                        seen.insert(decl.id());
                    }
                }
                for (_, decl) in model.symbols().iter_local() {
                    if let Some(value) = decl.as_value_letting() {
                        visit(Arg::Value(value.clone()), &mut seen, &mut inputs);
                    } else if let Some(var) = decl.as_find() {
                        visit(Arg::Domain(var.domain.clone()), &mut seen, &mut inputs);
                    }
                }
                visit(Arg::Value(model.root().clone()), &mut seen, &mut inputs);
                if let Some(obj) = &model.objective {
                    visit(Arg::Value(obj.expression.clone()), &mut seen, &mut inputs);
                }
            }
        }
        let mut table = definitions.write();
        let name = table.gen_sym();
        let decl = DeclarationPtr::new(
            name,
            DeclarationKind::ModuleBody(Moo::new(Self {
                parameters,
                inputs,
                result,
            })),
        );
        table.insert(decl.clone());
        decl
    }

    /// Retrieve the checked body of a module call without expanding it.
    pub fn get(decl: &DeclarationPtr) -> Moo<Self> {
        let DeclarationKind::ModuleBody(body) = &*decl.kind() else {
            crate::bug!("expected a checked module body")
        };
        body.clone()
    }

    /// The open local problem of a model-valued definition.
    pub fn model(&self) -> &Model {
        let ResultBody::Model(model) = &self.result else {
            crate::bug!("expected a model-valued body")
        };
        model
    }

    // Both refinements require every declared value and the cost to be
    // defined, even when asking only about feasibility or hiding a field.
    fn instantiate(&self, subst: &Substitution<'_>) -> (Vec<E>, Option<Objective>) {
        let mut terms = self
            .model()
            .constraints()
            .iter()
            .map(|c| subst.expression(c))
            .collect::<Vec<_>>();
        for (_, d) in self.model().symbols().iter_local() {
            if let Some(e) = d.as_value_letting() {
                subst.expression(&e).require_value(&mut terms);
            }
        }
        let mut objective = self.model().objective.clone();
        if let Some(obj) = &mut objective {
            obj.expression = subst.expression(&obj.expression);
            obj.expression.require_value(&mut terms);
        }
        (terms, objective)
    }

    /// Capture only the operands that survive substitution. Calls in these
    /// operands remain calls, including calls nested in generator bindings.
    pub fn call(
        callee: &DeclarationPtr,
        bindings: &[(DeclarationPtr, E)],
        kind: Kind,
        source: String,
    ) -> LettingApplication {
        let body = Self::get(callee);
        let result_type = match kind {
            Kind::Count => ReturnType::Int,
            Kind::Sat | Kind::Choice => ReturnType::Bool,
            Kind::All => ReturnType::Set(Box::new(body.solution_type())),
            Kind::ChoiceDomain => body.choice_type(),
            Kind::Value | Kind::Domain => {
                let ResultBody::Member(arg) = &body.result else {
                    crate::bug!("expected a member")
                };
                arg.return_type()
            }
        };
        let arguments = body
            .inputs
            .iter()
            .map(|input| {
                let value = bindings
                    .iter()
                    .find(|(d, _)| d == input.ptr())
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| E::from(input.clone()));
                Arg::Value(value)
            })
            .collect();
        LettingApplication {
            function: Reference::new(callee.clone()),
            module: Some(Operation {
                kind,
                source,
                site: None,
            }),
            arguments,
            captures: vec![],
            named: vec![],
            result_type,
            result_axes: vec![],
        }
    }
}

impl Operation {
    fn bindings(body: &Body, call: &LettingApplication) -> Vec<(DeclarationPtr, E)> {
        body.inputs
            .iter()
            .zip(&call.arguments)
            .map(|(r, arg)| {
                let Arg::Value(e) = arg else {
                    crate::bug!("a module input must be a value")
                };
                (r.ptr().clone(), e.clone())
            })
            .collect()
    }

    pub(crate) fn expand_value(&self, call: &LettingApplication) -> E {
        let body = Body::get(call.function.ptr());
        let bindings = Self::bindings(&body, call);
        let value = match &body.result {
            ResultBody::Member(Arg::Value(value)) => {
                Substitution::new(SymbolTablePtr::new(), &bindings).expression(value)
            }
            ResultBody::Model(_) if self.kind == Kind::Choice => {
                let Some(Arg::Value(selected)) = call.arguments.last() else {
                    crate::bug!("missing chosen solution")
                };
                body.choice_constraint(&bindings, selected.clone())
            }
            ResultBody::Model(_) => {
                problem::resolve(call).unwrap_or_else(|| body.query(&bindings, self.kind))
            }
            _ => crate::bug!("expected a value operation"),
        };
        // A bound can first become decision-dependent here, after actual
        // arguments replace the formals. Keep these guards local to the call.
        if matches!(
            crate::domain_tightening::finite::check_open_generators(&value),
            Ok(true)
        ) && let Ok(prepared) = crate::domain_tightening::generators::prepare(value.clone())
        {
            return prepared;
        }
        value
    }

    pub(crate) fn expand_domain(&self, call: &LettingApplication) -> Option<DomainPtr> {
        let body = Body::get(call.function.ptr());
        let bindings = Self::bindings(&body, call);
        match &body.result {
            ResultBody::Member(Arg::Domain(d)) => {
                Some(Substitution::new(SymbolTablePtr::new(), &bindings).domain(d))
            }
            ResultBody::Model(_) => body.choice_domain(&bindings),
            _ => crate::bug!("expected a domain operation"),
        }
    }
}

/// The scopes a module owns outside ordinary expression traversal. In
/// particular, these tables must survive serialisation of an unopened call.
pub(super) fn owned_tables(decl: &DeclarationPtr) -> Vec<SymbolTablePtr> {
    use uniplate::Biplate;
    if !matches!(
        &*decl.kind(),
        DeclarationKind::Module(_) | DeclarationKind::ModuleBody(_)
    ) {
        return vec![];
    }
    let mut pending = vec![decl.clone()];
    let mut seen = std::collections::BTreeSet::new();
    let mut tables = vec![];
    while let Some(decl) = pending.pop() {
        if !seen.insert(decl.id()) {
            continue;
        }
        let start = tables.len();
        match &*decl.kind() {
            DeclarationKind::Module(def) => tables.push(def.specialisations.clone()),
            DeclarationKind::ModuleBody(body) => {
                tables.push(body.parameters.clone());
                match &body.result {
                    ResultBody::Model(model) => {
                        tables.push(model.symbols_ptr_unchecked().clone());
                        tables.extend(Biplate::<SymbolTablePtr>::universe_bi(model.root()));
                        if let Some(obj) = &model.objective {
                            tables.extend(Biplate::<SymbolTablePtr>::universe_bi(&obj.expression));
                        }
                    }
                    ResultBody::Member(arg) => {
                        tables.extend(Biplate::<SymbolTablePtr>::universe_bi(arg))
                    }
                }
            }
            DeclarationKind::ParameterisedLetting(def) => {
                tables.push(def.scope.clone());
                tables.extend(Biplate::<SymbolTablePtr>::universe_bi(&def.body));
            }
            DeclarationKind::ValueLetting(value, _) => {
                tables.extend(Biplate::<SymbolTablePtr>::universe_bi(value));
            }
            _ => continue,
        }
        for table in &tables[start..] {
            pending.extend(table.read().iter_local().map(|(_, local)| local.clone()));
        }
    }
    tables
}
