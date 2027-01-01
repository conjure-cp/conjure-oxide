//! Optimisation and certification before publishing SMT solutions.

use std::time::Duration;

use z3::{Optimize, Params, SatResult, Solver, ast::Int};

use super::{
    IntTheory, adaptor::search_status_from_terminal_result, helpers::atom_to_ast,
    store::SymbolStore,
};
use crate::ast::{Atom, Expression, GroundDomain, Objective, OptimiseDirection, serde::ObjId};
use crate::collections::{HashSet, HashSetExt};
use crate::solver::adaptors::SolveTimeBudget;
use crate::solver::{SearchComplete, SearchIncomplete, SearchStatus, SolverError, SolverResult};

/// Build an optimiser over the loaded constraints and the objective's actual integer value.
pub(super) fn optimiser(
    solver: &Solver,
    store: &SymbolStore,
    objective: &Objective,
) -> SolverResult<(Optimize, Int)> {
    let Expression::Atomic(_, atom) = &objective.expression else {
        return Err(SolverError::ModelInvalid(format!(
            "SMT objective must be atomic after normalisation: {}",
            objective.expression
        )));
    };
    let (value, domain) = objective_atom(store, atom, &mut HashSet::new())?;
    if let Some(domain) = domain
        && !domain.is_finite()
    {
        return Err(SolverError::ModelFeatureNotSupported(String::from(
            "SMT optimisation requires a finite integer objective domain",
        )));
    }
    // Essence integer objectives use signed order, including when represented by bit-vectors.
    let value = value
        .as_int()
        .or_else(|| value.as_bv().map(|bv| bv.to_int(true)))
        .ok_or_else(|| {
            SolverError::ModelInvalid(String::from("SMT objective is not an integer"))
        })?;
    let optimiser = Optimize::new();
    for assertion in solver.get_assertions() {
        optimiser.assert(assertion);
    }
    match objective.direction {
        OptimiseDirection::Minimising => optimiser.minimize(&value),
        OptimiseDirection::Maximising => optimiser.maximize(&value),
    }
    Ok((optimiser, value))
}

/// Fix a certified optimum, or return a terminal status without emitting an incumbent.
pub(super) fn fix_optimum(
    solver: &Solver,
    store: &SymbolStore,
    objective: &Objective,
    budget: SolveTimeBudget,
) -> SolverResult<Option<SearchStatus>> {
    if budget.expired() {
        return Ok(Some(SearchStatus::Incomplete(SearchIncomplete::Timeout)));
    }
    let (optimiser, value) = optimiser(solver, store, objective)?;
    if let Some(parameters) = budget.remaining().map(timeout_parameters) {
        optimiser.set_params(&parameters);
    }
    match optimiser.check(&[]) {
        SatResult::Unsat => return Ok(Some(SearchStatus::Complete(SearchComplete::NoSolutions))),
        SatResult::Unknown => {
            return search_status_from_terminal_result(
                false,
                Some(SatResult::Unknown),
                optimiser.get_reason_unknown(),
            )
            .map(Some);
        }
        SatResult::Sat => {}
    }
    if budget.expired() {
        return Ok(Some(SearchStatus::Incomplete(SearchIncomplete::Timeout)));
    }
    let optimum = optimiser
        .get_model()
        .and_then(|model| model.eval(&value, true))
        .ok_or_else(|| {
            SolverError::Runtime(String::from("Z3 did not return an objective value"))
        })?;
    let better = match objective.direction {
        OptimiseDirection::Minimising => value.lt(&optimum),
        OptimiseDirection::Maximising => value.gt(&optimum),
    };
    if budget.expired() {
        return Ok(Some(SearchStatus::Incomplete(SearchIncomplete::Timeout)));
    }
    solver.push();
    solver.assert(better);
    if let Some(parameters) = budget.remaining().map(timeout_parameters) {
        solver.set_params(&parameters);
    }
    let certificate = solver.check();
    let reason = solver.get_reason_unknown();
    solver.pop(1);
    match certificate {
        SatResult::Unsat => {
            solver.assert(value.eq(&optimum));
            Ok(None)
        }
        SatResult::Unknown => {
            search_status_from_terminal_result(false, Some(certificate), reason).map(Some)
        }
        SatResult::Sat => Err(SolverError::ModelFeatureNotSupported(String::from(
            "Z3 did not establish a finite optimum for the objective",
        ))),
    }
}

/// Set the Z3 timeout to the remaining solve time, rounded up to milliseconds.
pub(super) fn timeout_parameters(remaining: Duration) -> Params {
    let milliseconds = remaining.as_nanos().div_ceil(1_000_000);
    let mut parameters = Params::new();
    parameters.set_u32(
        "timeout",
        u32::try_from(milliseconds).unwrap_or(u32::MAX).max(1),
    );
    parameters
}

/// Follow atomic aliases and identity integer representations without expanding letting bodies.
fn objective_atom<'a>(
    store: &'a SymbolStore,
    atom: &Atom,
    seen: &mut HashSet<ObjId>,
) -> SolverResult<(z3::ast::Dynamic, Option<&'a GroundDomain>)> {
    if let Atom::Reference(reference) = atom {
        if let Some((domain, value, _)) = store.get(&reference.name()) {
            return Ok((value.clone(), Some(domain.as_ref())));
        }
        if !seen.insert(reference.id()) {
            return Err(SolverError::ModelInvalid(format!(
                "Cyclic alias in SMT objective: {}",
                reference.name()
            )));
        }
        if let Some(inner) = reference.resolve_atomic() {
            return objective_atom(store, &inner, seen);
        }
        let representations = reference.ptr().reprs();
        for theory in [IntTheory::Lia, IntTheory::Bv] {
            for (_, state) in representations.iter() {
                if IntTheory::from_repr_short_name(state.rule().short_name()) != Some(theory) {
                    continue;
                }
                let variables = state.repr_vars();
                if variables.len() == 1
                    && let Some((domain, value, _)) = store.get(&variables[0].name())
                {
                    return Ok((value.clone(), Some(domain.as_ref())));
                }
            }
        }
        return Err(SolverError::ModelInvalid(format!(
            "SMT objective reference is not a loaded integer or atomic alias: {}",
            reference.name()
        )));
    }
    atom_to_ast(store, atom).map(|value| (value, None))
}
