use std::any::type_name;
use std::fmt::format;
use std::hash::Hash;
use std::iter::Inspect;
use std::ops::Deref;
use std::ptr::null;
use std::vec;

use clap::error;
use minion_sys::ast::{Model, Tuple};
use rustsat::encodings::am1::Def;
use rustsat::solvers::SolverResult;
use rustsat::types::{Assignment, Clause, Lit, TernaryVal, Var as satVar};
use std::collections::BTreeMap;
use std::result::Result::Ok;
use std::time::Duration;
use tracing_subscriber::filter::DynFilterFn;
use ustr::Ustr;

use super::backend::{SatBackend, SatSolver};

use crate::ast::pretty::pretty_vec;
use crate::ast::serde::HasId;
use crate::ast::{Atom, Expression, GroundDomain, Literal, Metadata, Moo, Name};
use crate::bug_assert;
use crate::representation::util::try_up_via;
use crate::rule_engine::{get_rule_sets_for_solver_family, rewrite_model_with_configured_rewriter};
use crate::settings::current_rewriter;
use crate::solver::SearchComplete::NoSolutions;
use crate::solver::adaptors::SolveTimeBudget;
use crate::solver::adaptors::rustsat::decisions::{EncodingCache, compile_decisions_with_cache};
use crate::solver::{
    self, SearchStatus, SolveSuccess, SolverAdaptor, SolverCallback, SolverError, SolverFamily,
    SolverMutCallback, private,
};
use crate::stats::SolverStats;
use crate::{Model as ConjureModel, ast as conjure_ast, bug};
use crate::{into_matrix_expr, matrix_expr};

use rustsat::instances::{BasicVarManager, Cnf, ManageVars, SatInstance};

use thiserror::Error;
use uniplate::Uniplate;

use itertools::Itertools;
/// A [SolverAdaptor] with runtime selection among the compiled SAT backends.
pub struct Sat {
    __non_constructable: private::Internal,
    solver_seed: u32,
    timeout: Option<Duration>,
    model_inst: Option<SatInstance>,
    // Ordered maps keep solution blocking clauses stable across solver runs.
    var_map: Option<BTreeMap<Name, Lit>>,
    solver_inst: SatSolver,
    /// Primary finds. These are enumerated and used to block further solutions.
    decision_refs: Option<Vec<Name>>,
    /// `findAux` booleans. Reported from one solver assignment, never used to block.
    auxiliary_refs: Option<Vec<Name>>,
    objective: Option<super::objective::CompiledObjective>,
    cache: EncodingCache,
    dominance_expression: Option<Expression>,
    dominance_model_template: Option<ConjureModel>,
}

impl private::Sealed for Sat {}

impl Default for Sat {
    fn default() -> Self {
        Self::new(SatBackend::default())
    }
}

impl Sat {
    /// Creates an adaptor using a specific compiled backend.
    pub fn new(backend: SatBackend) -> Self {
        Self {
            __non_constructable: private::Internal,
            solver_seed: 0,
            timeout: None,
            solver_inst: SatSolver::new(backend),
            var_map: None,
            model_inst: None,
            decision_refs: None,
            auxiliary_refs: None,
            objective: None,
            cache: EncodingCache::default(),
            dominance_expression: None,
            dominance_model_template: None,
        }
    }

    /// Encode a known contradiction with one empty clause, even if some finds
    /// have no Boolean representation.
    fn load_contradiction(&mut self) {
        let mut inst = SatInstance::new();
        inst.add_clause(Clause::new());
        self.decision_refs = Some(Vec::new());
        self.auxiliary_refs = Some(Vec::new());
        self.var_map = Some(BTreeMap::new());
        self.model_inst = Some(inst);
    }

    /// Sets the seed used by the SAT solver's random search behaviour.
    ///
    /// With BatSat, only zero (the default settings) is supported; other values
    /// cause solving to return an error.
    pub fn with_solver_seed(mut self, solver_seed: u32) -> Self {
        self.solver_seed = solver_seed;
        self
    }

    /// Sets one wall-clock budget shared by every SAT call made while enumerating solutions.
    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }
}

fn sub_in_solution_into_dominance_expr(
    expr: &Expression,
    solution: &BTreeMap<Name, Literal>,
) -> Option<Expression> {
    match expr {
        Expression::FromSolution(_, atom_expr) => {
            if let Atom::Reference(reference) = atom_expr.as_ref() {
                let var_name = reference.name();
                let value = solution.get(&var_name)?;
                let value = if let Some(domain) = reference.resolved_domain() {
                    if domain.as_ref() == &GroundDomain::Bool {
                        match value {
                            Literal::Bool(x) => Literal::Bool(*x),
                            Literal::Int(1) => Literal::Bool(true),
                            Literal::Int(0) => Literal::Bool(false),
                            _ => return None,
                        }
                    } else {
                        value.clone()
                    }
                } else {
                    value.clone()
                };

                return Some(Expression::Atomic(Metadata::new(), Atom::Literal(value)));
            }
            Some(expr.clone())
        }
        _ => Some(expr.clone()),
    }
}

fn sub_in_solution_into_current_refs(
    expr: &Expression,
    solution: &BTreeMap<Name, Literal>,
) -> Option<Expression> {
    match expr {
        Expression::Atomic(_, Atom::Reference(reference)) => {
            let var_name = reference.name();
            let value = solution.get(&var_name)?;
            let value = if let Some(domain) = reference.resolved_domain() {
                if domain.as_ref() == &GroundDomain::Bool {
                    match value {
                        Literal::Bool(x) => Literal::Bool(*x),
                        Literal::Int(1) => Literal::Bool(true),
                        Literal::Int(0) => Literal::Bool(false),
                        _ => return None,
                    }
                } else {
                    value.clone()
                }
            } else {
                value.clone()
            };

            Some(Expression::Atomic(Metadata::new(), Atom::Literal(value)))
        }
        _ => Some(expr.clone()),
    }
}

fn swap_from_solution_to_current_ref(expr: &Expression) -> Option<Expression> {
    match expr {
        Expression::FromSolution(_, atom_expr) => Some(Expression::Atomic(
            Metadata::new(),
            atom_expr.as_ref().clone(),
        )),
        _ => Some(expr.clone()),
    }
}

fn rewrite_dominance_to_block_dominated_futures(
    dominance_expression: &Expression,
    solution: &BTreeMap<Name, Literal>,
) -> Expression {
    Expression::Not(
        Metadata::new(),
        Moo::new(
            dominance_expression
                .rewrite(&|e| sub_in_solution_into_current_refs(&e, solution))
                .rewrite(&|e| swap_from_solution_to_current_ref(&e)),
        ),
    )
}

fn add_represented_decision_values(solution: &mut BTreeMap<Name, Literal>, model: &ConjureModel) {
    let symbols = model.symbols().clone();
    let names = symbols.clone().into_iter().map(|x| x.0).collect_vec();
    let representations = names
        .into_iter()
        .filter_map(|name| {
            symbols
                .representations_for(&name)
                .map(|reprs| (name, reprs))
        })
        .filter_map(|(name, reprs)| {
            if reprs.is_empty() {
                return None;
            }
            if reprs.len() > 1 || reprs[0].len() != 1 {
                return None;
            }
            Some((name, reprs[0][0].clone()))
        })
        .collect_vec();

    for (name, representation) in representations {
        let Ok(value) = representation.value_up(solution) else {
            continue;
        };
        solution.insert(name, value);
    }

    for (_, declaration) in symbols.iter_local() {
        if declaration.reprs().is_empty() {
            continue;
        }
        let value = {
            let lookup: crate::representation::types::LookupFn<'_> =
                Box::new(|decl| solution.get(&decl.name()).cloned());
            try_up_via(declaration.clone(), &lookup)
        };
        if let Ok(value) = value {
            solution.insert(declaration.name().clone(), value);
        }
    }
}

fn get_ref_sols(
    find_refs: Vec<Name>,
    sol: Assignment,
    var_map: BTreeMap<Name, Lit>,
) -> BTreeMap<Name, Literal> {
    let mut solution: BTreeMap<Name, Literal> = BTreeMap::new();

    for reference in find_refs {
        // lit is `Nothing` for variables that don't exist. This should have thrown an error at parse-time.
        let lit: Lit = match var_map.get(&reference) {
            Some(a) => *a,
            None => bug!(
                "There should never be a non-just literal occurring here. Something is broken upstream."
            ),
        };

        solution.insert(
            reference,
            match sol[lit.var()] {
                TernaryVal::True => Literal::Int(1),
                TernaryVal::False => Literal::Int(0),
                TernaryVal::DontCare => Literal::Int(2),
            },
        );
    }

    solution
}

/// One assignment of each `findAux` variable.
///
/// A don't-care auxiliary is fixed to false rather than enumerated. Solution blocking uses
/// primary finds only, so either value would otherwise become its own solution.
fn single_auxiliary_assignment(
    names: &[Name],
    sol: &Assignment,
    var_map: &BTreeMap<Name, Lit>,
) -> BTreeMap<Name, Literal> {
    let mut assignment = get_ref_sols(names.to_vec(), sol.clone(), var_map.clone());
    for value in assignment.values_mut() {
        if *value == Literal::Int(2) {
            *value = Literal::Int(0);
        }
    }
    assignment
}

// Representation names retain their original source through every nesting level.
fn is_user_visible_solution_var(name: &Name) -> bool {
    match name {
        Name::User(_) => true,
        Name::Machine(_) => false,
        Name::Represented(fields) => is_user_visible_solution_var(&fields.0),
        Name::WithRepresentation(source, _) => is_user_visible_solution_var(source),
    }
}

fn blocking_clause_for_solution(
    solution: &BTreeMap<Name, Literal>,
    var_map: &BTreeMap<Name, Lit>,
) -> Result<Clause, SolverError> {
    let mut clause = Clause::new();

    for (name, value) in solution {
        let lit = var_map.get(name).copied().ok_or_else(|| {
            SolverError::Runtime(format!(
                "Missing SAT variable for solution variable {name} when building blocking clause"
            ))
        })?;

        let blocking_lit = match value {
            Literal::Bool(true) | Literal::Int(1) => !lit,
            Literal::Bool(false) | Literal::Int(0) => lit,
            Literal::Int(2) => {
                return Err(SolverError::Runtime(format!(
                    "Cannot build blocking clause from dont-care assignment for {name}"
                )));
            }
            other => {
                return Err(SolverError::Runtime(format!(
                    "Cannot build SAT blocking clause from non-boolean value {other:?} for {name}"
                )));
            }
        };

        clause.add(blocking_lit);
    }

    Ok(clause)
}

impl Sat {
    fn add_dominance_constraints_for_solution(
        dominance_expression: Option<&Expression>,
        dominance_model_template: Option<&ConjureModel>,
        solver: &mut SatSolver,
        solution: &BTreeMap<Name, Literal>,
        var_map: &mut BTreeMap<Name, Lit>,
        next_free: &mut u32,
        cache: &mut EncodingCache,
    ) -> Result<(), SolverError> {
        let Some(dominance_expression) = dominance_expression else {
            return Ok(());
        };

        let Some(model_template) = dominance_model_template else {
            return Ok(());
        };

        let rewritten_dominance =
            rewrite_dominance_to_block_dominated_futures(dominance_expression, solution);

        let mut dominance_model = model_template.clone();
        dominance_model.replace_constraints(vec![]);
        dominance_model.replace_sat_decisions(vec![]);
        dominance_model.dominance = None;
        dominance_model.objective = None;
        dominance_model.add_constraint(rewritten_dominance);

        // Prefer the rule sets the model was built with, but fall back to resolving them for this
        // adaptor's own family: an embedder is not obliged to populate the context, and rewriting
        // a dominance constraint with no rules at all silently produces a model referring to
        // variables that representations have since replaced.
        let rule_sets = {
            let from_context = dominance_model.context.read().unwrap().rule_sets.clone();
            if from_context.is_empty() {
                get_rule_sets_for_solver_family(SolverFamily::Sat)
            } else {
                from_context
            }
        };
        let rewritten =
            rewrite_model_with_configured_rewriter(dominance_model, &rule_sets, current_rewriter())
                .map_err(|e| {
                    SolverError::Runtime(format!(
                        "Failed to rewrite dominance constraint into SAT decisions: {e}"
                    ))
                })?;

        let mut instance: SatInstance = SatInstance::new();
        instance
            .var_manager_mut()
            .increase_next_free(satVar::new(*next_free));
        compile_decisions_with_cache(rewritten.sat_decisions(), &mut instance, var_map, cache)?;
        for constraint in rewritten.constraints() {
            compile_decisions_with_cache(
                &[crate::ast::SatEncodingDecision::Assert(constraint.clone())],
                &mut instance,
                var_map,
                cache,
            )?;
        }
        let (cnf, manager): (Cnf, BasicVarManager) = instance.into_cnf();
        *next_free = manager.n_used();
        solver
            .add_cnf(cnf)
            .map_err(|e| SolverError::Runtime(format!("Failed adding dominance encoding: {e}")))?;

        Ok(())
    }
}

impl SolverAdaptor for Sat {
    fn solve_with_ties(
        &mut self,
        mut callback: SolverCallback,
        mut on_tie: Option<SolverCallback>,
        _: private::Internal,
    ) -> Result<SolveSuccess, SolverError> {
        let budget = SolveTimeBudget::new(self.timeout);
        let timeout_enabled = self.timeout.is_some();
        let dominance_expression = self.dominance_expression.clone();
        let dominance_model_template = self.dominance_model_template.clone();
        let mut objective = self.objective.take();
        let mut objective_assumptions = Vec::new();
        let mut best_cost = None;
        let mut fixed = false;
        let mut solver = &mut self.solver_inst;
        solver.set_seed(self.solver_seed)?;
        let mut var_map = self.var_map.clone().ok_or_else(|| {
            SolverError::Runtime("Variable map is missing when retrieving solution".to_string())
        })?;

        let cnf: (Cnf, BasicVarManager) = self
            .model_inst
            .clone()
            .ok_or_else(|| SolverError::Runtime("Model instance is missing".to_string()))?
            .into_cnf();

        let mut next_free = cnf.1.n_used();
        solver.add_cnf(cnf.0).map_err(|e| {
            SolverError::Runtime(format!("Failed adding CNF to SAT solver before solve: {e}"))
        })?;

        if timeout_enabled {
            solver.set_budget(budget);
        }

        let mut has_sol = false;
        loop {
            if budget.expired() {
                return Ok(SolveSuccess {
                    stats: SolverStats::default(),
                    status: SearchStatus::Incomplete(solver::SearchIncomplete::Timeout),
                });
            }

            if let (Some(goal), Some(cost)) = (&mut objective, best_cost) {
                let mut instance: SatInstance = SatInstance::new();
                instance
                    .var_manager_mut()
                    .increase_next_free(satVar::new(next_free));
                objective_assumptions =
                    goal.bound(cost, fixed, &mut instance, &mut var_map, &mut self.cache)?;
                let (cnf, manager): (Cnf, BasicVarManager) = instance.into_cnf();
                next_free = manager.n_used();
                solver.add_cnf(cnf).map_err(|error| {
                    SolverError::Runtime(format!("Failed adding objective bound: {error}"))
                })?;
                if fixed {
                    // From now on enumerate as a satisfaction problem.
                    objective = None;
                }
            }

            let res = match solver.solve_assumps(&objective_assumptions) {
                Ok(r) => r,
                Err(e) => {
                    return Err(SolverError::Runtime(format!(
                        "Solver encountered an error during solving: {}",
                        e
                    )));
                }
            };

            match res {
                SolverResult::Sat => {}
                SolverResult::Unsat => {
                    if best_cost.is_some()
                        && let Some(report) = on_tie.take()
                    {
                        fixed = true;
                        callback = report;
                        continue;
                    }
                    return Ok(SolveSuccess {
                        stats: SolverStats {
                            conjure_solver_wall_time_s: -1.0,
                            solver_family: Some(self.get_family()),
                            solver_adaptor: Some("SAT".to_string()),
                            ..Default::default()
                        },
                        status: if has_sol {
                            SearchStatus::Complete(solver::SearchComplete::HasSolutions)
                        } else {
                            SearchStatus::Complete(NoSolutions)
                        },
                    });
                }
                SolverResult::Interrupted => {
                    if timeout_enabled {
                        return Ok(SolveSuccess {
                            stats: SolverStats::default(),
                            status: SearchStatus::Incomplete(solver::SearchIncomplete::Timeout),
                        });
                    }
                    return Err(SolverError::Runtime(
                        "SAT solver was interrupted".to_string(),
                    ));
                }
            };

            let mut sol: Assignment = match solver.full_solution() {
                Ok(s) => s,
                Err(e) => {
                    return Err(SolverError::Runtime(format!(
                        "Solver encountered an error when retrieving solution: {}",
                        e
                    )));
                }
            };

            let find_refs = self.decision_refs.clone().ok_or_else(|| {
                SolverError::Runtime(
                    "Decision references are missing when retrieving solution".to_string(),
                )
            })?;

            for (name, lit) in &var_map {
                let inserter = sol.var_value(lit.var());
                sol.assign_var(lit.var(), inserter);
            }

            has_sol = true;
            let sol_old = get_ref_sols(find_refs, sol.clone(), var_map.clone());
            let full_assignment_solution = get_ref_sols(
                var_map.keys().cloned().collect(),
                sol.clone(),
                var_map.clone(),
            );
            // One assignment of each findAux. Don't-care values are not searched.
            let auxiliary_assignment = single_auxiliary_assignment(
                self.auxiliary_refs.as_deref().unwrap_or(&[]),
                &sol,
                &var_map,
            );

            tracing::info!("old solution {:#?}", sol_old);

            let solutions = enumerate_all_solutions(sol_old);

            for solution in solutions {
                let mut reported = solution.clone();
                reported.extend(auxiliary_assignment.clone());
                tracing::info!("completed solution: {:#?}", reported);
                if budget.expired() {
                    return Ok(SolveSuccess {
                        stats: SolverStats::default(),
                        status: SearchStatus::Incomplete(solver::SearchIncomplete::Timeout),
                    });
                }
                if !callback(reported.clone().into_iter().collect()) {
                    // callback false
                    return Ok(SolveSuccess {
                        stats: SolverStats {
                            conjure_solver_wall_time_s: -1.0,
                            solver_family: Some(self.get_family()),
                            solver_adaptor: Some("SAT".to_string()),
                            ..Default::default()
                        },
                        status: SearchStatus::Incomplete(solver::SearchIncomplete::UserTerminated),
                    });
                }

                if let Some(objective) = objective.as_mut() {
                    let mut completed = sol.clone();
                    for literal in var_map.values() {
                        if completed.var_value(literal.var()) == TernaryVal::DontCare {
                            completed.assign_var(literal.var(), TernaryVal::False);
                        }
                    }
                    for (name, value) in &solution {
                        if let Some(literal) = var_map.get(name) {
                            let value = match value {
                                Literal::Bool(value) => *value,
                                Literal::Int(value) => *value != 0,
                                _ => continue,
                            };
                            completed.assign_var(
                                literal.var(),
                                TernaryVal::from(if literal.is_pos() { value } else { !value }),
                            );
                        }
                    }
                    // A better witness may exist for the very same visible
                    // assignment. The strict bound alone excludes this one.
                    best_cost = Some(objective.cost(&completed));
                    break;
                }
                let mut dominance_solution = full_assignment_solution.clone();
                dominance_solution.extend(reported.clone());
                if let Some(model_template) = dominance_model_template.as_ref() {
                    add_represented_decision_values(&mut dominance_solution, model_template);
                }

                Sat::add_dominance_constraints_for_solution(
                    dominance_expression.as_ref(),
                    dominance_model_template.as_ref(),
                    solver,
                    &dominance_solution,
                    &mut var_map,
                    &mut next_free,
                    &mut self.cache,
                )?;

                let blocking_cl = blocking_clause_for_solution(&solution, &var_map)?;
                tracing::info!("adding blocking clause for solution: {:#?}", solution);
                solver.add_clause(blocking_cl).map_err(|e| {
                    SolverError::Runtime(format!(
                        "Failed adding solution blocking clause to SAT solver: {e}"
                    ))
                })?;
                // Dominance can invalidate the remaining free completions of this assignment.
                if dominance_expression.is_some() {
                    break;
                }
            }
        }
    }

    fn solve_mut(
        &mut self,
        callback: SolverMutCallback,
        _: private::Internal,
    ) -> Result<SolveSuccess, SolverError> {
        Err(SolverError::OpNotSupported("solve_mut".to_owned()))
    }

    fn load_model(&mut self, model: ConjureModel, _: private::Internal) -> Result<(), SolverError> {
        self.objective = None;
        self.cache = EncodingCache::default();
        self.dominance_expression = model.dominance.as_ref().map(|expr| match expr {
            Expression::DominanceRelation(_, inner) => inner.as_ref().clone(),
            _ => expr.clone(),
        });
        self.dominance_model_template = self.dominance_expression.as_ref().map(|_| model.clone());

        // A residual false constraint makes the whole model unsatisfiable, even when previous
        // rewrites already emitted decisions. Preserve it before inspecting unencoded finds.
        if model
            .constraints()
            .iter()
            .any(|constraint| *constraint == false.into())
        {
            self.load_contradiction();
            return Ok(());
        }

        let sym_tab = model.symbols().deref().clone();

        let mut finds: Vec<Name> = Vec::new();
        let mut auxiliaries: Vec<Name> = Vec::new();
        let mut var_map: BTreeMap<Name, Lit> = BTreeMap::new();

        for (name, decl) in sym_tab.into_iter_local() {
            if decl.as_find().is_none() {
                continue;
            }

            if !decl.reprs().is_empty() {
                continue;
            }

            let domain = decl
                .domain()
                .expect("Decision variable should have a domain");
            let domain = domain.resolve().map_err(|error| {
                SolverError::ModelInvalid(format!(
                    "Cannot resolve domain of decision variable '{name}': {error}"
                ))
            })?;

            // An empty find has no possible value or encoding. This can arise
            // after tightening `x in {}`, even if false is already a SAT decision.
            // An empty element domain inside a collection still allows the empty collection.
            if matches!(domain.as_ref(), GroundDomain::Empty(_))
                || matches!(domain.as_ref(), GroundDomain::Int(ranges, _) if ranges.iter().all(|r| r.is_empty()))
            {
                self.load_contradiction();
                return Ok(());
            }

            // Everything reaching the solver must be Boolean by now. Integers are encoded into
            // Booleans by their representation, and a declaration that has one was skipped above.
            if domain.as_ref() != &GroundDomain::Bool {
                Err(SolverError::ModelInvalid(format!(
                    "Only Boolean Decision Variables supported, but '{name}' has domain {domain}"
                )))?;
            }
            // Only expose non-internal boolean variables in solver solutions. Machine names are
            // auxiliaries introduced during rewriting and can create huge powersets of don't-care
            // assignments without changing the semantic solution. `findAux` variables stay in the
            // model, but solution blocking uses primary finds only.
            if domain.as_ref() == &GroundDomain::Bool && is_user_visible_solution_var(&name) {
                if decl.is_find_auxiliary() {
                    auxiliaries.push(name);
                } else {
                    finds.push(name);
                }
            }
        }

        self.decision_refs = Some(finds.clone());
        self.auxiliary_refs = Some(auxiliaries.clone());

        let model_objective_required = model.objective.is_some();
        let m_clone = model;

        // All constraints should have terminal encoding decisions.
        // the remaining constraint (if it exists) should just be a true/false expression
        let constraints = m_clone.constraints();
        bug_assert!(
            constraints.is_empty()
                || (constraints.len() == 1
                    && (constraints[0] == true.into() || constraints[0] == false.into())),
            "Un-encoded constraints in the model: {}",
            pretty_vec(constraints)
        );

        let decisions = m_clone.sat_decisions();

        let mut inst = SatInstance::new();
        finds.sort_by_key(ToString::to_string);
        auxiliaries.sort_by_key(ToString::to_string);
        for name in finds.into_iter().chain(auxiliaries) {
            var_map.insert(name, inst.new_lit());
        }
        compile_decisions_with_cache(decisions, &mut inst, &mut var_map, &mut self.cache)?;
        let objectives: Vec<_> = decisions
            .iter()
            .filter(|decision| {
                matches!(decision, crate::ast::SatEncodingDecision::Objective { .. })
            })
            .collect();
        if objectives.len() > 1 || (model_objective_required && objectives.is_empty()) {
            return Err(SolverError::ModelInvalid(
                "SAT requires exactly one compiled decision for an optimisation objective".into(),
            ));
        }
        if let Some(decision) = objectives.first() {
            self.objective = Some(super::objective::CompiledObjective::new(
                decision,
                &mut inst,
                &mut var_map,
                &mut self.cache,
            )?);
        }

        self.var_map = Some(var_map);
        let cnf: (Cnf, BasicVarManager) = inst.clone().into_cnf();
        tracing::info!("CNF: {:?}", cnf.0);
        self.model_inst = Some(inst);

        Ok(())
    }

    fn init_solver(&mut self, _: private::Internal) {}

    fn get_family(&self) -> SolverFamily {
        SolverFamily::Sat
    }

    fn get_name(&self) -> &'static str {
        "sat"
    }

    fn write_solver_input_file(
        &self,
        writer: &mut Box<dyn std::io::Write>,
    ) -> Result<(), std::io::Error> {
        // TODO: add comments saying what conjure oxide variables each clause has
        // e.g.
        //      c y x z
        //        1 2 3
        //      c x -y
        //        1 -1
        // This will require handwriting a dimacs writer, but that should be easy. For now, just
        // let rustsat write the dimacs.

        let model = self.model_inst.clone().unwrap_or_else(|| {
            bug!("model should exist when we write the solver input file, as we should be in the LoadedModel state");
        });
        let (cnf, var_manager): (Cnf, BasicVarManager) = model.into_cnf();
        cnf.write_dimacs(writer, var_manager.n_used())
    }
}

/// Expand free Boolean assignments lazily so limits can stop exponential completion.
fn enumerate_all_solutions(
    mut solution: BTreeMap<Name, Literal>,
) -> impl Iterator<Item = BTreeMap<Name, Literal>> {
    let mut dont_cares: Vec<_> = solution
        .iter()
        .filter(|(_, value)| **value == Literal::Int(2))
        .map(|(name, _)| name.clone())
        .collect();
    dont_cares.sort_by_cached_key(ToString::to_string);
    for name in &dont_cares {
        solution.remove(name);
    }
    (0..dont_cares.len()).powerset().map(move |trues| {
        let mut completed = solution.clone();
        for (index, name) in dont_cares.iter().enumerate() {
            completed.insert(
                name.clone(),
                Literal::Int(i32::from(trues.contains(&index))),
            );
        }
        completed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{DeclarationPtr, Domain, Moo, Reference};
    #[cfg(feature = "sat-batsat")]
    #[test]
    fn batsat_rejects_unsupported_seed() {
        let mut sat = Sat::new(SatBackend::Batsat).with_solver_seed(1);
        let result = sat.solve(Box::new(|_| true), private::Internal);
        assert!(
            matches!(result, Err(SolverError::Runtime(message)) if message.contains("solver seed"))
        );
    }

    #[test]
    fn zero_timeout_stops_before_first_sat_call() {
        for &backend in <SatBackend as clap::ValueEnum>::value_variants() {
            let mut sat = Sat::new(backend).with_timeout(Some(Duration::ZERO));
            sat.model_inst = Some(SatInstance::default());
            sat.var_map = Some(BTreeMap::new());
            sat.decision_refs = Some(Vec::new());

            let result = sat
                .solve(Box::new(|_| true), private::Internal)
                .expect("a timeout is a non-crashing incomplete search");

            assert_eq!(
                result.status,
                SearchStatus::Incomplete(solver::SearchIncomplete::Timeout)
            );
        }
    }

    #[test]
    fn each_backend_enumerates_solutions_and_detects_unsat() {
        use std::sync::{Arc, Mutex};

        for &backend in <SatBackend as clap::ValueEnum>::value_variants() {
            let x = Name::User("x".into());
            let y = Name::User("y".into());
            let aux_x = x.clone();
            let aux_y = y.clone();
            let mut inst = SatInstance::default();
            let x_lit = inst.new_lit();
            let y_lit = inst.new_lit();
            inst.add_clause([x_lit, y_lit].into_iter().collect());

            let mut sat = Sat::new(backend);
            sat.model_inst = Some(inst.clone());
            sat.var_map = Some(BTreeMap::from([(x.clone(), x_lit), (y.clone(), y_lit)]));
            sat.decision_refs = Some(vec![x.clone(), y.clone()]);
            let solutions = Arc::new(Mutex::new(Vec::new()));
            let collected = solutions.clone();
            let result = sat
                .solve(
                    Box::new(move |solution| {
                        collected
                            .lock()
                            .unwrap()
                            .push((solution[&x].clone(), solution[&y].clone()));
                        true
                    }),
                    private::Internal,
                )
                .unwrap();
            assert_eq!(
                result.status,
                SearchStatus::Complete(solver::SearchComplete::HasSolutions),
                "{backend}"
            );
            let solutions = solutions.lock().unwrap();
            assert_eq!(solutions.len(), 3, "{backend}");
            for (x, y) in [(0, 1), (1, 0), (1, 1)] {
                assert!(
                    solutions.contains(&(Literal::Int(x), Literal::Int(y))),
                    "{backend}"
                );
            }

            // y is findAux: x \/ y has two solutions, not one for each value of y.
            let mut sat = Sat::new(backend);
            sat.model_inst = Some(inst.clone());
            sat.var_map = Some(BTreeMap::from([
                (aux_x.clone(), x_lit),
                (aux_y.clone(), y_lit),
            ]));
            sat.decision_refs = Some(vec![aux_x.clone()]);
            sat.auxiliary_refs = Some(vec![aux_y.clone()]);
            let solutions = Arc::new(Mutex::new(Vec::new()));
            let collected = solutions.clone();
            let result = sat
                .solve(
                    Box::new(move |solution| {
                        collected
                            .lock()
                            .unwrap()
                            .push((solution[&aux_x].clone(), solution[&aux_y].clone()));
                        true
                    }),
                    private::Internal,
                )
                .unwrap();
            assert_eq!(
                result.status,
                SearchStatus::Complete(solver::SearchComplete::HasSolutions),
                "{backend}"
            );
            let solutions = solutions.lock().unwrap();
            assert_eq!(solutions.len(), 2, "{backend}");
            assert!(
                solutions.contains(&(Literal::Int(0), Literal::Int(1))),
                "{backend}"
            );
            assert_eq!(
                solutions
                    .iter()
                    .filter(|(x, _)| *x == Literal::Int(1))
                    .count(),
                1,
                "{backend}"
            );

            inst.add_clause([x_lit].into_iter().collect());
            inst.add_clause([!x_lit].into_iter().collect());
            let mut sat = Sat::new(backend);
            sat.model_inst = Some(inst);
            sat.var_map = Some(BTreeMap::new());
            sat.decision_refs = Some(Vec::new());
            let result = sat
                .solve(
                    Box::new(|_| crate::bug!("unsatisfiable CNF has no solutions")),
                    private::Internal,
                )
                .unwrap();
            assert_eq!(
                result.status,
                SearchStatus::Complete(NoSolutions),
                "{backend}"
            );
        }
    }

    #[test]
    fn from_solution_substitution_replaces_reference_with_literal() {
        let x = Name::User(Ustr::from("x"));
        let x_ref = DeclarationPtr::new_value_letting(
            x.clone(),
            Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(0))),
        );

        let expr = Expression::FromSolution(
            Metadata::new(),
            Moo::new(Atom::Reference(Reference::new(x_ref))),
        );
        let mut solution = BTreeMap::new();
        solution.insert(x, Literal::Int(7));

        let replaced = sub_in_solution_into_dominance_expr(&expr, &solution)
            .expect("FromSolution should be replaced when solution contains the variable");

        assert!(matches!(
            replaced,
            Expression::Atomic(_, Atom::Literal(Literal::Int(7)))
        ));
    }

    #[test]
    fn from_solution_substitution_returns_none_for_missing_solution_value() {
        let x = Name::User(Ustr::from("x"));
        let x_ref = DeclarationPtr::new_value_letting(
            x,
            Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(0))),
        );
        let expr = Expression::FromSolution(
            Metadata::new(),
            Moo::new(Atom::Reference(Reference::new(x_ref))),
        );
        let solution = BTreeMap::new();

        assert!(sub_in_solution_into_dominance_expr(&expr, &solution).is_none());
    }

    #[test]
    fn from_solution_substitution_coerces_ints_to_bool_for_bool_refs() {
        let x = Name::User(Ustr::from("x"));
        let x_ref = DeclarationPtr::new_find(x.clone(), Domain::bool());
        let expr = Expression::FromSolution(
            Metadata::new(),
            Moo::new(Atom::Reference(Reference::new(x_ref))),
        );
        let mut solution = BTreeMap::new();
        solution.insert(x, Literal::Int(1));

        let replaced = sub_in_solution_into_dominance_expr(&expr, &solution)
            .expect("FromSolution should be replaced when solution contains the variable");

        assert!(matches!(
            replaced,
            Expression::Atomic(_, Atom::Literal(Literal::Bool(true)))
        ));
    }
}
