//! Collect solver results and reconstruct high-level Essence values.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::Model;
use crate::ast::SymbolTablePtr;
use crate::ast::categories::{Category, CategoryOf};
use crate::ast::{Atom, DeclarationPtr, Expression, GroundDomain, Literal, Metadata, Name};
use crate::bug_assert;
use crate::collections::{HashMap, HashSet};
use crate::representation::Representation;
use crate::representation::util::try_up;
use crate::settings::{configured_rule_trace_enabled, rule_trace_enabled, set_rule_trace_enabled};
use crate::solver::{SearchIncomplete, SearchStatus, Solver, SolverCallback};
use uniplate::Uniplate;

struct RuleTraceGuard(bool);

impl Drop for RuleTraceGuard {
    fn drop(&mut self) {
        set_rule_trace_enabled(self.0);
    }
}

/// Coerces a literal into the type expected by a reference domain when possible.
///
/// This is currently used to turn `0`/`1` solver outputs back into boolean
/// literals before substituting them into dominance expressions.
fn literal_for_reference_domain(
    reference_domain: Option<GroundDomain>,
    value: &Literal,
) -> Option<Literal> {
    if matches!(reference_domain, Some(GroundDomain::Bool)) {
        return match value {
            Literal::Bool(x) => Some(Literal::Bool(*x)),
            Literal::Int(1) => Some(Literal::Bool(true)),
            Literal::Int(0) => Some(Literal::Bool(false)),
            _ => None,
        };
    }

    Some(value.clone())
}

/// Replaces `fromSolution(x)` occurrences with the value of `x` from a previous solution.
fn substitute_from_solution(
    expr: &Expression,
    previous_solution: &BTreeMap<Name, Literal>,
) -> Option<Expression> {
    match expr {
        Expression::FromSolution(_, atom_expr) => {
            let Atom::Reference(reference) = atom_expr.as_ref() else {
                return Some(expr.clone());
            };

            let name = reference.name();
            let value = previous_solution.get(&name)?;
            let reference_domain = reference.resolved_domain().map(|x| x.as_ref().clone());
            let value = literal_for_reference_domain(reference_domain, value)?;
            Some(Expression::Atomic(Metadata::new(), Atom::Literal(value)))
        }
        _ => Some(expr.clone()),
    }
}

/// Replaces direct variable references with values from the candidate solution.
fn substitute_current_solution_refs(
    expr: &Expression,
    candidate_solution: &BTreeMap<Name, Literal>,
) -> Option<Expression> {
    match expr {
        Expression::Atomic(_, Atom::Reference(reference)) => {
            let name = reference.name();
            let value = candidate_solution.get(&name)?;
            let reference_domain = reference.resolved_domain().map(|x| x.as_ref().clone());
            let value = literal_for_reference_domain(reference_domain, value)?;
            Some(Expression::Atomic(Metadata::new(), Atom::Literal(value)))
        }
        _ => Some(expr.clone()),
    }
}

/// Evaluates whether `candidate_solution` dominates `previous_solution`.
///
/// The dominance expression is instantiated with values from both solutions and
/// then constant-folded to a boolean result.
fn does_solution_dominate(
    dominance_expression: &Expression,
    candidate_solution: &BTreeMap<Name, Literal>,
    previous_solution: &BTreeMap<Name, Literal>,
) -> bool {
    let expr = dominance_expression
        .rewrite(&|e| substitute_from_solution(&e, previous_solution))
        .rewrite(&|e| substitute_current_solution_refs(&e, candidate_solution));

    matches!(
        crate::ast::eval::eval_constant(&expr),
        Some(Literal::Bool(true))
    )
}

/// Removes solutions that are dominated by another solution in the result set.
fn retroactively_prune_dominated(
    solutions: &[BTreeMap<Name, Literal>],
    dominance_expression: &Expression,
    limit: Option<usize>,
) -> Vec<BTreeMap<Name, Literal>> {
    solutions
        .iter()
        .enumerate()
        .filter_map(|(i, solution)| {
            let dominated = solutions.iter().enumerate().any(|(j, candidate)| {
                i != j && does_solution_dominate(dominance_expression, candidate, solution)
            });
            (!dominated).then(|| solution.clone())
        })
        .take(limit.unwrap_or(usize::MAX))
        .collect()
}

type Solution = BTreeMap<Name, Literal>;

/// Reconstruction is shared by post-processing and the callback that checks
/// whether a tie represents a new Essence solution.
struct Reconstruction {
    symbols: SymbolTablePtr,
    representations: Vec<(Name, Box<dyn Representation>)>,
    structured_declarations: Vec<DeclarationPtr>,
    primary: Vec<Name>,
}

impl Reconstruction {
    fn new(symbols_ptr: &SymbolTablePtr) -> Self {
        let symbols = symbols_ptr.read();

        // Get the representations for each variable by name, since some variables are
        // divided into multiple auxiliary variables(see crate::representation::Representation)
        let names = symbols.clone().into_iter().map(|x| x.0).collect::<Vec<_>>();
        let representations = names
            .into_iter()
            .filter_map(|x| symbols.representations_for(&x).map(|repr| (x, repr)))
            .filter_map(|(name, reprs)| {
                if reprs.is_empty() {
                    return None;
                }
                bug_assert!(
                    reprs.len() <= 1,
                    "multiple representations for a variable is not yet implemented"
                );

                assert_eq!(
                    reprs[0].len(),
                    1,
                    "nested representations are not yet implemented"
                );
                Some((name, reprs[0][0].clone()))
            })
            .collect::<Vec<_>>();

        let structured_declarations: Vec<DeclarationPtr> = symbols
            .iter_local()
            .filter(|(name, declaration)| {
                // `category_of` follows a value letting into its body, and from there into every
                // letting that body names. Those declarations have no representations, so skip them
                // before walking the chain.
                matches!(name, Name::User(_))
                    && !declaration.reprs().is_empty()
                    && declaration.category_of() >= Category::Decision
            })
            .map(|(_, declaration)| declaration.clone())
            .collect();

        let primary = symbols
            .iter_local()
            .filter(|(name, decl)| {
                matches!(name, Name::User(_))
                    && decl.as_find().is_some()
                    && !decl.is_find_auxiliary()
            })
            .map(|(name, _)| name.clone())
            .collect();
        Self {
            symbols: symbols_ptr.clone(),
            representations,
            structured_declarations,
            primary,
        }
    }

    fn rebuild(&self, sol: &mut Solution) -> anyhow::Result<()> {
        let symbols = self.symbols.read();
        // Get the value of complex variables using their auxiliary variables
        for (name, representation) in self.representations.iter() {
            if sol.contains_key(name) {
                continue;
            }

            let value = representation.value_up(sol).map_err(|err| {
                anyhow::anyhow!(
                    "failed to reconstruct value for variable {name} from solver solution: {err}"
                )
            })?;
            sol.insert(name.clone(), value);
        }

        if !self.structured_declarations.is_empty() {
            let raw_assignment: HashMap<Name, Literal> = sol.clone().into_iter().collect();
            for declaration in &self.structured_declarations {
                let value = try_up(declaration.clone(), &raw_assignment).map_err(|err| {
                    anyhow::anyhow!(
                        "failed to reconstruct value for variable {}: {err}",
                        declaration.name()
                    )
                })?;
                sol.insert(declaration.name().clone(), value);
            }
        }

        // Minion represents native booleans as integers; return the declared Essence type.
        for (name, value) in sol.iter_mut() {
            let is_bool = symbols
                .lookup(name)
                .and_then(|declaration| declaration.domain())
                .is_some_and(|domain| domain.is_bool());
            if is_bool {
                match value {
                    Literal::Int(0) => *value = Literal::Bool(false),
                    Literal::Int(1) => *value = Literal::Bool(true),
                    _ => {}
                }
            }
        }

        Ok(())
    }

    fn key(&self, sol: &Solution) -> anyhow::Result<Vec<Literal>> {
        self.primary
            .iter()
            .map(|name| {
                sol.get(name)
                    .map(Literal::canonical_value)
                    .ok_or_else(|| anyhow::anyhow!("missing value for decision variable {name}"))
            })
            .collect()
    }
}

#[derive(Default)]
struct SearchResults {
    solutions: Vec<Solution>,
    /// Distinct projected assignments for satisfaction or proved optima.
    projected: HashSet<Vec<Literal>>,
    error: Option<anyhow::Error>,
}

impl SearchResults {
    /// Only a callback stopping at its requested limit constitutes a
    /// complete answer. An incumbent does not prove optimality.
    fn check_status(
        &self,
        status: SearchStatus,
        search_limit: Option<usize>,
        limit: Option<usize>,
    ) -> anyhow::Result<()> {
        let reached = search_limit.is_some_and(|n| self.solutions.len() >= n)
            || limit.is_some_and(|n| self.projected.len() >= n);
        if let SearchStatus::Incomplete(reason) = status
            && !(reason == SearchIncomplete::UserTerminated && reached)
        {
            return Err(anyhow::anyhow!("solver search incomplete: {reason:?}"));
        }
        Ok(())
    }

    fn add_tie(
        &mut self,
        reconstruction: &Reconstruction,
        mut candidate: Solution,
    ) -> anyhow::Result<()> {
        if self.projected.is_empty() {
            // The last improvement is the first optimum. Earlier improvements
            // are kept in discovery order and do not count towards the limit.
            for solution in &mut self.solutions {
                reconstruction.rebuild(solution)?;
            }
            let first = self
                .solutions
                .last()
                .ok_or_else(|| anyhow::anyhow!("tie reported before any optimum"))?;
            self.projected.insert(reconstruction.key(first)?);
        }
        reconstruction.rebuild(&mut candidate)?;
        if self.projected.insert(reconstruction.key(&candidate)?) {
            self.solutions.push(candidate);
        }
        Ok(())
    }
}

/// Options for collecting high-level solutions from a rewritten model.
#[derive(Clone, Debug)]
pub struct SolutionOptions {
    /// Positive solution limit, or zero to enumerate all solutions.
    /// For dominance relations the limit counts undominated solutions.
    /// For optimisation the limit counts distinct optimal solutions.
    pub number_of_solutions: i32,
    /// Also retain earlier improving solutions, in the order the solver found them.
    pub keep_intermediate_solutions: bool,
    /// Write the solver's native input format to this path before searching.
    pub solver_input_file: Option<PathBuf>,
    /// Include solver-time constraint dominance rewrites in configured rule traces.
    pub rule_trace_cdp: bool,
}

impl Default for SolutionOptions {
    fn default() -> Self {
        Self {
            number_of_solutions: 1,
            keep_intermediate_solutions: false,
            solver_input_file: None,
            rule_trace_cdp: false,
        }
    }
}

/// Wall-clock phases of collecting solutions from a compiled model.
#[derive(Clone, Copy, Debug, Default)]
pub struct SolutionCollectionTimings {
    /// Time spent loading the rewritten model into the solver.
    pub backend_time_s: f64,
    /// Time inside the solver call, including solution callbacks and solver-time rewrites.
    pub search_time_s: f64,
    /// Time spent reconstructing values and pruning dominated solutions.
    pub solution_processing_time_s: f64,
}

/// Collect and reconstruct model solutions.
///
/// `num_sols` is a positive limit, or zero to enumerate all solutions. Optimisation
/// counts distinct optima. Earlier improvements may be retained without using up the limit.
pub fn get_solutions(
    solver: Solver,
    model: Model,
    num_sols: i32,
    keep_intermediate_solutions: bool,
    solver_input_file: &Option<PathBuf>,
    rule_trace_cdp: bool,
) -> Result<Vec<BTreeMap<Name, Literal>>, anyhow::Error> {
    get_solutions_with_timings(
        solver,
        model,
        num_sols,
        keep_intermediate_solutions,
        solver_input_file,
        rule_trace_cdp,
    )
    .map(|(solutions, _)| solutions)
}

/// Collect solutions together with measured backend, search and reconstruction times.
pub fn get_solutions_with_timings(
    solver: Solver,
    model: Model,
    num_sols: i32,
    keep_intermediate_solutions: bool,
    solver_input_file: &Option<PathBuf>,
    rule_trace_cdp: bool,
) -> Result<(Vec<BTreeMap<Name, Literal>>, SolutionCollectionTimings), anyhow::Error> {
    let _rule_trace = RuleTraceGuard(rule_trace_enabled());
    set_rule_trace_enabled(rule_trace_cdp && configured_rule_trace_enabled());

    anyhow::ensure!(
        num_sols >= 0,
        "number of solutions must be non-negative (zero requests all)"
    );

    let is_optimisation = model.objective.is_some();

    let dominance_expression = model.dominance.as_ref().map(|expr| match expr {
        Expression::DominanceRelation(_, inner) => inner.as_ref().clone(),
        _ => expr.clone(),
    });

    let adaptor_name = solver.get_name();

    tracing::info!(target: "conjure::stage", adaptor = adaptor_name, "building solver model");

    // Create for later since we consume the model when loading it
    let symbols_ptr = model.symbols_ptr_unchecked().clone();

    let backend_started_at = Instant::now();
    let solver = solver.load_model(model)?;
    let backend_time_s = backend_started_at.elapsed().as_secs_f64();

    if let Some(solver_input_file) = solver_input_file {
        tracing::info!(target: "conjure::stage",
            "Writing solver input file to {}",
            solver_input_file.display()
        );
        let file = Box::new(std::fs::File::create(solver_input_file)?);
        solver.write_solver_input_file(&mut (file as Box<dyn std::io::Write>))?;
    }

    tracing::info!(target: "conjure::stage", adaptor = adaptor_name, "running solver");

    let setup_started_at = Instant::now();
    let reconstruction = Arc::new(Reconstruction::new(&symbols_ptr));
    let setup_time = setup_started_at.elapsed();
    let results = Arc::new(Mutex::new(SearchResults::default()));
    let limit = usize::try_from(num_sols).ok().filter(|&n| n > 0);
    // An improving solution may be suboptimal. A later candidate can also
    // dominate any of the first n. Only satisfaction can stop immediately.
    let search_limit = limit.filter(|_| !is_optimisation && dominance_expression.is_none());
    let ordinary = results.clone();
    let project = !is_optimisation
        && symbols_ptr
            .read()
            .iter_local()
            .any(|(name, d)| matches!(name, Name::User(_)) && d.is_find_auxiliary());
    let satisfaction = (project && dominance_expression.is_none()).then(|| reconstruction.clone());
    let callback: SolverCallback = Box::new(move |assignment| {
        let mut results = ordinary.lock().unwrap();
        if is_optimisation && !keep_intermediate_solutions {
            results.solutions.clear();
        }
        let mut solution = assignment.into_iter().collect();
        if let Some(reconstruction) = &satisfaction {
            match reconstruction
                .rebuild(&mut solution)
                .and_then(|()| reconstruction.key(&solution))
            {
                Ok(key) => {
                    if !results.projected.insert(key) {
                        return true;
                    }
                }
                Err(err) => {
                    results.error = Some(err);
                    return false;
                }
            }
        }
        results.solutions.push(solution);
        search_limit.is_none_or(|n| results.solutions.len() < n)
    });
    let on_tie: Option<SolverCallback> = if is_optimisation && limit != Some(1) {
        let results = results.clone();
        let reconstruction = reconstruction.clone();
        Some(Box::new(move |assignment| {
            let mut results = results.lock().unwrap();
            if let Err(error) = results.add_tie(&reconstruction, assignment.into_iter().collect()) {
                results.error = Some(error);
                return false;
            }
            limit.is_none_or(|n| results.projected.len() < n)
        }))
    } else {
        None
    };

    let search_started_at = Instant::now();
    let solver = solver
        .solve_with_ties(callback, on_tie)
        .map_err(|err| anyhow::anyhow!("solver failed while collecting solutions: {err}"))?;

    let search_time_s = search_started_at.elapsed().as_secs_f64();
    let processing_started_at = Instant::now();
    let search_status = solver.search_status();
    solver.save_stats_to_context();

    let results = std::mem::take(&mut *results.lock().unwrap());
    if let Some(error) = results.error {
        return Err(error);
    }
    results.check_status(search_status, search_limit, limit)?;

    let mut sols = results.solutions;
    if results.projected.is_empty() {
        for solution in &mut sols {
            reconstruction.rebuild(solution)?;
        }
    }

    if let Some(dominance_expression) = dominance_expression.as_ref() {
        let pre_prune_len = sols.len();
        let mut pruned = retroactively_prune_dominated(
            &sols,
            dominance_expression,
            if project { None } else { limit },
        );
        if project {
            let mut seen = HashSet::default();
            let mut projected = Vec::new();
            for solution in pruned {
                if seen.insert(reconstruction.key(&solution)?) {
                    projected.push(solution);
                }
                if Some(projected.len()) == limit {
                    break;
                }
            }
            pruned = projected;
        }
        let post_prune_len = pruned.len();

        tracing::info!(
            target: "conjure::stage",
            retained = post_prune_len,
            considered = pre_prune_len,
            "pruned dominated solutions"
        );

        sols = pruned;
    }

    // Dominance can compare auxiliary objective values. Discard them only
    // after pruning, once all comparisons have used the solver's values.
    for sol in sols.iter_mut() {
        sol.retain(|name, _| !matches!(name, Name::Represented(_) | Name::Machine(_)));
    }
    Ok((
        sols,
        SolutionCollectionTimings {
            backend_time_s,
            search_time_s,
            solution_processing_time_s: (setup_time + processing_started_at.elapsed())
                .as_secs_f64(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Domain, Moo, Reference};

    #[test]
    fn improvements_do_not_complete_an_interrupted_optimisation() {
        let stopped = SearchStatus::Incomplete(SearchIncomplete::UserTerminated);
        let timeout = SearchStatus::Incomplete(SearchIncomplete::Timeout);
        let mut results = SearchResults {
            solutions: vec![Solution::new(), Solution::new()],
            ..Default::default()
        };
        // Two improving solutions still require a proof.
        assert!(results.check_status(stopped, None, Some(2)).is_err());
        assert!(results.check_status(timeout, None, Some(1)).is_err());
        // The proof is complete, but the enumeration is not.
        results.projected.insert(vec![Literal::Int(1)]);
        assert!(results.check_status(stopped, None, Some(2)).is_err());
        assert!(results.check_status(timeout, None, Some(2)).is_err());
        results.projected.insert(vec![Literal::Int(2)]);
        results.check_status(stopped, None, Some(2)).unwrap();
        assert!(results.check_status(stopped, None, None).is_err());
        assert!(results.check_status(timeout, None, Some(2)).is_err());
    }

    #[test]
    fn retroactive_pruning_removes_dominated_prior_solution() {
        let x = Name::User("x".into());
        let x_ref = Expression::Atomic(
            Metadata::new(),
            Atom::Reference(Reference::new(DeclarationPtr::new_find(
                x.clone(),
                Domain::bool(),
            ))),
        );
        let dominance_expression = Expression::Imply(
            Metadata::new(),
            Moo::new(x_ref),
            Moo::new(Expression::FromSolution(
                Metadata::new(),
                Moo::new(Atom::Reference(Reference::new(DeclarationPtr::new_find(
                    x.clone(),
                    Domain::bool(),
                )))),
            )),
        );

        let mut sol_true = BTreeMap::new();
        sol_true.insert(x.clone(), Literal::Int(1));
        let mut sol_false = BTreeMap::new();
        sol_false.insert(x, Literal::Int(0));

        let pruned = retroactively_prune_dominated(
            &[sol_true, sol_false.clone()],
            &dominance_expression,
            None,
        );

        assert_eq!(pruned, vec![sol_false]);
    }
}
