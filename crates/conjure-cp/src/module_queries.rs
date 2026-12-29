//! Decide how to answer each module query when its value is first demanded.
//! A query is either rewritten in place, or solved in an independent model
//! for each distinct assignment of its (possibly captured) inputs.

use crate::collections::HashMap;
use crate::{
    ast::{
        AbstractLiteral, DeclarationPtr, Expression as E, GroundDomain, LettingApplication,
        LettingArgument as Arg, Literal, Metadata, Moo, Reference, SymbolTablePtr,
        ac_operators::ACOperatorKind as Op,
        comprehension::scope::detach_comprehension_scopes,
        eval_constant,
        letting::Substitution,
        module::{Body, Kind, Site, with_query_resolver},
        serde::ObjId,
    },
    pipeline::{Config, Pipeline},
    rule_engine::rewrite_model,
    settings::{self, Heuristic, Rewriter},
    solutions::get_solutions,
};
use anyhow::{Context, Result};
use std::{cell::RefCell, rc::Rc, str::FromStr, time::Instant};

/// A refinement of `solve(M, sat)`, `solve(M, count)` or `solve(M, all)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Rewrite as a finite query in the enclosing problem.
    Fold,
    /// Obtain an exact answer from an independent solver search.
    Separate,
}

/// An override at one source location, or a default for all queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub site: Option<Site>,
    pub strategy: Strategy,
}

impl FromStr for Choice {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (site, strategy) = if let Some((location, value)) = s.rsplit_once('=') {
            let mut parts = location.rsplitn(3, ':');
            let position = |n: Option<&str>| {
                n.and_then(|x| x.parse::<usize>().ok())
                    .filter(|x| *x > 0)
                    .ok_or_else(|| {
                        format!(
                            "invalid location '{location}', expected [FILE:]LINE:COLUMN (1-based)"
                        )
                    })
            };
            let column = position(parts.next())?;
            let line = position(parts.next())?;
            let file = match parts.next() {
                Some("") => return Err(format!("missing file name in '{location}'")),
                file => file.map(Into::into),
            };
            (Some(Site { file, line, column }), value)
        } else {
            (None, s)
        };
        let strategy = match strategy {
            "fold" => Strategy::Fold,
            "separate" => Strategy::Separate,
            _ => {
                return Err(format!(
                    "unknown module query strategy '{strategy}', expected fold or separate"
                ));
            }
        };
        Ok(Choice { site, strategy })
    }
}

impl Choice {
    fn matches(&self, actual: &Site) -> bool {
        self.site.as_ref().is_some_and(|s| {
            s.line == actual.line
                && s.column == actual.column
                && s.file.as_ref().is_none_or(|f| {
                    actual.file.as_ref().is_some_and(|path| {
                        path.ends_with(f)
                            || (f.is_absolute() && path.canonicalize().is_ok_and(|p| p == *f))
                    })
                })
        })
    }
}

type AnswerKey = (ObjId, Kind, Vec<E>);
type TableKey = (ObjId, Kind, Inputs);

pub(super) struct Queries {
    config: Config,
    choices: RefCell<HashMap<Site, Strategy>>,
    // The checked body determines the fields, even if a decision becomes
    // constant in this row. Keep exact answers separate for all three modes.
    answers: RefCell<HashMap<AnswerKey, Literal>>,
    // A rule can inspect a symbolic call several times before rewriting it.
    // Keep a template indexed by the actual axes and their current domains.
    tables: RefCell<HashMap<TableKey, E>>,
    failure: RefCell<Option<anyhow::Error>>,
}

impl Queries {
    pub(super) fn new(config: &Config) -> Rc<Self> {
        Rc::new(Self {
            config: config.clone(),
            choices: RefCell::default(),
            answers: RefCell::default(),
            tables: RefCell::default(),
            failure: RefCell::default(),
        })
    }

    pub(super) fn run<T>(self: &Rc<Self>, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let q = self.clone();
        let result = with_query_resolver(Some(Rc::new(move |call| q.resolve(call))), f);
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        result
    }

    fn choose(&self, call: &LettingApplication, site: &Site) -> Strategy {
        use Strategy::{Fold, Separate};
        if let Some(strategy) = self.choices.borrow().get(site) {
            return *strategy;
        }
        let overrides = &self.config.module_queries;
        let choice = overrides
            .iter()
            .rev()
            .find(|c| c.matches(site))
            .or_else(|| overrides.iter().rev().find(|c| c.site.is_none()));
        let strategy = if let Some(choice) = choice {
            choice.strategy
        } else {
            let labels = [
                format!("fold {call} at {site}"),
                format!("separate {call} at {site}"),
            ];
            let options = labels.each_ref().map(String::as_str);
            let index =
                match self.config.heuristic {
                    Heuristic::Compact => usize::from(call.arguments.iter().all(
                        |arg| matches!(arg, Arg::Value(e) if e.decision_dependency().is_none()),
                    )),
                    Heuristic::First => 0,
                    Heuristic::Random => settings::next_heuristic_random_index(2),
                    Heuristic::Interactive => settings::next_heuristic_interactive_index(&options),
                    Heuristic::All => settings::next_heuristic_all_index(&options),
                };
            [Fold, Separate][index]
        };
        tracing::info!(target: "conjure::stage", %site, query = %call, ?strategy, "refining module query");
        self.choices.borrow_mut().insert(site.clone(), strategy);
        strategy
    }

    fn resolve(&self, call: &LettingApplication) -> Option<E> {
        let op = call.module.as_ref()?;
        let site = op.site.as_ref()?;
        if self.failure.borrow().is_some() {
            return crate::ast::undefined_value(&call.result_type);
        }
        if self.choose(call, site) == Strategy::Fold {
            return None;
        }
        let explicit = self.config.heuristic == Heuristic::Interactive
            || self
                .config
                .module_queries
                .iter()
                .any(|c| c.matches(site) || c.site.is_none());
        let result = match Inputs::new(call, explicit) {
            Ok(inputs) => self.lookup(call, site, op.kind, inputs),
            Err(error) if !explicit => {
                tracing::info!(target: "conjure::stage", %site, query = %call, %error, "folding module query because the inputs cannot be tabulated");
                self.choices
                    .borrow_mut()
                    .insert(site.clone(), Strategy::Fold);
                return None;
            }
            Err(error) => Err(error.context("cannot tabulate the inputs, use --module-query fold")),
        };
        match result {
            Ok(answer) => Some(answer),
            Err(error) => {
                // The AST API is infallible. Propagate the original failure
                // at the pipeline boundary without starting a second search
                // or building a potentially enormous finite rewrite.
                self.failure.borrow_mut().get_or_insert_with(|| {
                    error.context(format!("separate search failed for {call} at {site}"))
                });
                crate::ast::undefined_value(&call.result_type)
            }
        }
    }

    fn lookup(
        &self,
        call: &LettingApplication,
        site: &Site,
        kind: Kind,
        inputs: Inputs,
    ) -> Result<E> {
        if inputs.axes.is_empty() {
            return Ok(self.answer(call, site, kind, inputs.arguments)?.into());
        }
        let key = (call.function.id(), kind, inputs);
        if let Some(template) = self.tables.borrow().get(&key) {
            return Ok(detach_comprehension_scopes(template.clone()));
        }
        tracing::info!(target: "conjure::stage", %site, query = %call, rows = key.2.size, "tabulating module query");
        let mut table = vec![];
        key.2.visit(&mut vec![], &mut |guard, values| {
            let answer = self.answer(call, site, kind, values)?;
            table.push((guard, answer));
            Ok(())
        })?;
        let template = Self::table(call, kind, table)?;
        let result = detach_comprehension_scopes(template.clone());
        self.tables.borrow_mut().insert(key, template);
        Ok(result)
    }

    fn table(call: &LettingApplication, kind: Kind, table: Vec<(E, Literal)>) -> Result<E> {
        if let Some((_, first)) = table.first()
            && table.iter().all(|(_, answer)| answer == first)
        {
            return Ok(first.clone().into());
        }
        Ok(match kind {
            Kind::Sat => {
                let guards: Vec<_> = table
                    .into_iter()
                    .filter_map(|(g, a)| (a == Literal::Bool(true)).then_some(g))
                    .collect();
                if guards.is_empty() {
                    false.into()
                } else {
                    Op::Or.as_expression(crate::into_matrix_expr![guards])
                }
            }
            Kind::Count => {
                let terms: Vec<_> = table
                    .into_iter()
                    .filter(|(_, a)| *a != Literal::Int(0))
                    .map(|(guard, answer)| {
                        let condition = E::ToInt(Metadata::new(), Moo::new(guard));
                        E::Product(
                            Metadata::new(),
                            Moo::new(crate::into_matrix_expr![vec![condition, E::from(answer)]]),
                        )
                    })
                    .collect();
                Op::Sum.as_expression(crate::into_matrix_expr![terms])
            }
            Kind::All => Body::get(call.function.ptr())
                .tabulated_solutions(call, table)
                .context("module result exceeds the index range")?,
            _ => crate::bug!("expected a module query"),
        })
    }

    fn answer(
        &self,
        call: &LettingApplication,
        site: &Site,
        kind: Kind,
        inputs: Vec<E>,
    ) -> Result<Literal> {
        let key = (call.function.id(), kind, inputs);
        if let Some(answer) = self.answers.borrow().get(&key) {
            return Ok(answer.clone());
        }
        let started = Instant::now();
        tracing::debug!(target: "conjure::stage", %site, inputs = ?key.2.iter().map(ToString::to_string).collect::<Vec<_>>(), "module inputs");
        let body = Body::get(call.function.ptr());
        let (mut model, projection) = body.problem(&key.2, kind);
        // A fresh context keeps the inner objective, search order, solver
        // statistics and any newly introduced variables local to this query.
        let inner = Pipeline::new(self.config.clone())?;
        model.context = inner.context();
        let rules = model.context.read().unwrap().rule_sets.clone();
        let Rewriter::Rewrite(config) = self.config.rewriter;
        let limit = i32::from(kind == Kind::Sat || projection.is_constant());
        let solutions = settings::with_compact_heuristic(|| {
            let rewritten = rewrite_model(&model, &rules, config)?;
            get_solutions(inner.solver()?, rewritten, limit, false, &None, false)
        })?;
        let answer = match kind {
            Kind::Sat => Literal::Bool(!solutions.is_empty()),
            Kind::Count => Literal::Int(
                i32::try_from(solutions.len()).context("module count exceeds the integer range")?,
            ),
            Kind::All => {
                let records = solutions
                    .iter()
                    .map(|s| {
                        projection
                            .record(s)
                            .context("could not reconstruct a module solution")
                    })
                    .collect::<Result<Vec<_>>>()?;
                AbstractLiteral::Set(records).into()
            }
            _ => crate::bug!("expected a module query"),
        };
        tracing::info!(
            target: "conjure::stage", %site, query = %call,
            solver = self.config.solver.as_str(), elapsed_s = started.elapsed().as_secs_f64(),
            "solved separate module query"
        );
        self.answers.borrow_mut().insert(key, answer.clone());
        Ok(answer)
    }
}

// An automatic choice should not commit us to a huge table. An explicit
// request for a separate search can enumerate a larger finite domain.
const MAX_AUTOMATIC_ROWS: usize = 256;

#[derive(PartialEq, Eq, Hash)]
struct Inputs {
    arguments: Vec<E>,
    axes: Vec<(DeclarationPtr, Moo<GroundDomain>)>,
    size: usize,
}

impl Inputs {
    // Canonicalise simple arithmetic so equivalent bindings can share a
    // search. Leave calls in the input expression until the local model
    // actually needs them, even when every operand is known.
    fn literal(value: &E) -> Option<Literal> {
        if value.depends_on_application() {
            return None;
        }
        eval_constant(value)
    }

    // Enumerate each free declaration once. Using the domains of expressions
    // would lose correlations in M(i,i+1) and omit the inactive case in
    // M(r.SAT.x). Bind r before evaluating the field.
    fn new(call: &LettingApplication, explicit: bool) -> Result<Self> {
        let scope = SymbolTablePtr::new();
        let mut arguments = vec![];
        let mut axes = vec![];
        let mut size = 1usize;
        for arg in &call.arguments {
            let Arg::Value(value) = arg else {
                crate::bug!("expected a value input")
            };
            if let Some(literal) = Self::literal(value) {
                arguments.push(E::from(literal));
                continue;
            }
            // Follow aliases without expanding nested applications. Keep
            // partial values intact so catchUndefined can handle them.
            let arg = Arg::Value(Substitution::new(scope.clone(), &[]).expression(value));
            for r in arg.dependencies() {
                if axes.iter().any(|(d, _)| d == r.ptr()) {
                    continue;
                }
                let domain = r.domain().with_context(|| format!("no domain for {r}"))?;
                let domain = domain
                    .resolve()
                    .with_context(|| format!("cannot enumerate {r}"))?;
                let length = usize::try_from(domain.length()?)?;
                size = size
                    .checked_mul(length)
                    .context("input table size overflow")?;
                anyhow::ensure!(
                    explicit || size <= MAX_AUTOMATIC_ROWS,
                    "more than {MAX_AUTOMATIC_ROWS} combinations of inputs"
                );
                axes.push((r.ptr().clone(), domain));
            }
            let Arg::Value(value) = arg else {
                crate::bug!("expected a value input")
            };
            arguments.push(value);
        }
        Ok(Self {
            arguments,
            axes,
            size,
        })
    }

    // Visit one assignment at a time. In particular a timeout in the first
    // row does not require constructing the remaining Cartesian product.
    fn visit(
        &self,
        row: &mut Vec<(DeclarationPtr, E)>,
        f: &mut impl FnMut(E, Vec<E>) -> Result<()>,
    ) -> Result<()> {
        if let Some((d, domain)) = self.axes.get(row.len()) {
            for value in domain.values()? {
                row.push((d.clone(), value.into()));
                self.visit(row, f)?;
                row.pop();
            }
            return Ok(());
        }
        let guards = row
            .iter()
            .map(|(d, value)| {
                E::Eq(
                    Metadata::new(),
                    Moo::new(Reference::new(d.clone()).into()),
                    Moo::new(value.clone()),
                )
            })
            .collect();
        let subst = Substitution::new(SymbolTablePtr::new(), row);
        let values = self
            .arguments
            .iter()
            .map(|arg| {
                let value = subst.expression(arg);
                Self::literal(&value).map(E::from).unwrap_or(value)
            })
            .collect();
        f(
            Op::And.as_expression(crate::into_matrix_expr![guards]),
            values,
        )
    }
}
