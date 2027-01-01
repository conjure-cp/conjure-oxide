use regex::Regex;
use std::sync::LazyLock;
use std::time::Duration;
use ustr::Ustr;

use minion_ast::Model as MinionModel;
use minion_sys::ast as minion_ast;
use minion_sys::error::{MinionError, RuntimeError};
use minion_sys::{
    PropLevel, Propagation, RunOptions, TimeLimit, ValOrder, VarOrder,
    run_minion_midsearch_with_options,
};

use crate::Model as ConjureModel;
use crate::ast::{self as conjure_ast, Expression, Name};
use crate::collections::{HashMap, HashMapExt, HashSet};
use crate::settings::{MinionPreprocessingLevel, SolverFamily, minion_preprocessing_level};
use crate::solver::SolverCallback;
use crate::solver::SolverMutCallback;
use crate::solver::adaptors::SolveTimeBudget;
use crate::stats::SolverStats;

use crate::solver::SearchComplete::{HasSolutions, NoSolutions};
use crate::solver::SearchIncomplete::{Timeout, UserTerminated};
use crate::solver::SearchStatus::{Complete, Incomplete};
use crate::solver::SolveSuccess;
use crate::solver::SolverAdaptor;
use crate::solver::SolverError;
use crate::solver::SolverError::OpNotImplemented;
use crate::solver::private;

use super::dominance_injection::{
    MIDSEARCH_AUX_PREFIX, add_dominance_constraints_for_solution, add_represented_decision_values,
    minion_error_to_solver_error,
};
use super::parse_model::model_to_minion;

/// A [SolverAdaptor] for interacting with Minion.
///
/// This adaptor uses the `minion_sys` crate to talk to Minion over FFI.
pub struct Minion {
    __non_constructable: private::Internal,
    model: Option<MinionModel>,
    solver_seed: u32,
    timeout: Option<Duration>,
    variable_order: Option<MinionVariableOrder>,
    value_order: Option<MinionValueOrder>,
    dominance_expression: Option<Expression>,
    dominance_model_template: Option<ConjureModel>,
}

/// Value-order override for Minion search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinionValueOrder {
    Ascend,
    Descend,
    Random,
}

/// Variable-order override for Minion search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinionVariableOrder {
    Static,
    SmallestDomainFirst,
    SmallestRatioFirst,
    LargestDomainFirst,
    Random,
    Conflict,
    WeightedDegree,
    DomainOverWeightedDegree,
}

impl MinionVariableOrder {
    /// The Minion heuristic, and whether to also shuffle the search order.
    ///
    /// `Random` is Minion's `-varorder random`: not a heuristic of its own, but
    /// the `-randomiseorder` flag applied on top of the default static order.
    fn to_minion(self) -> (VarOrder, bool) {
        match self {
            MinionVariableOrder::Static => (VarOrder::Static, false),
            MinionVariableOrder::SmallestDomainFirst => (VarOrder::Sdf, false),
            MinionVariableOrder::SmallestRatioFirst => (VarOrder::Srf, false),
            MinionVariableOrder::LargestDomainFirst => (VarOrder::Ldf, false),
            MinionVariableOrder::Random => (VarOrder::Static, true),
            MinionVariableOrder::Conflict => (VarOrder::Conflict, false),
            MinionVariableOrder::WeightedDegree => (VarOrder::Wdeg, false),
            MinionVariableOrder::DomainOverWeightedDegree => (VarOrder::DomOverWdeg, false),
        }
    }
}

impl From<MinionValueOrder> for ValOrder {
    fn from(value: MinionValueOrder) -> Self {
        match value {
            MinionValueOrder::Ascend => ValOrder::Ascend,
            MinionValueOrder::Descend => ValOrder::Descend,
            MinionValueOrder::Random => ValOrder::Random,
        }
    }
}

impl From<MinionPreprocessingLevel> for Propagation {
    fn from(level: MinionPreprocessingLevel) -> Self {
        Self {
            level: match level {
                MinionPreprocessingLevel::None => PropLevel::None,
                MinionPreprocessingLevel::Gac => PropLevel::Gac,
                MinionPreprocessingLevel::SacBoundsLimit => PropLevel::SacBounds,
            },
            limit: level == MinionPreprocessingLevel::SacBoundsLimit,
        }
    }
}

/// Converts a timeout to Minion's wall-clock limit.
///
/// Minion's timer has one-second resolution, so a sub-second remainder rounds
/// up rather than truncating to an immediate timeout.
fn wall_time_limit(timeout: Duration) -> TimeLimit {
    let seconds = timeout.as_secs() + u64::from(timeout.subsec_nanos() != 0);
    TimeLimit {
        seconds: u32::try_from(seconds).expect("Minion timeout does not fit in u32 seconds"),
        is_cpu_time: false,
    }
}

fn parse_name(minion_name: &str) -> Name {
    static MACHINE_NAME_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"__conjure_machine_name_([0-9]+)").unwrap());
    const REPRESENTED_JSON_PREFIX: &str = "__conjure_represented_name_json_";

    if let Some(caps) = MACHINE_NAME_RE.captures(minion_name) {
        conjure_ast::Name::Machine(caps[1].parse::<i32>().unwrap())
    } else if let Some(encoded) = minion_name.strip_prefix(REPRESENTED_JSON_PREFIX) {
        let bytes = (0..encoded.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        serde_json::from_slice(&bytes).unwrap()
    } else {
        conjure_ast::Name::User(Ustr::from(minion_name))
    }
}

/// A solution as reported by `minion_sys`, which uses a `std` HashMap.
#[allow(clippy::disallowed_types)]
type MinionSolution = std::collections::HashMap<minion_ast::VarName, minion_ast::Constant>;

fn translate_solution(
    solutions: MinionSolution,
) -> HashMap<conjure_ast::Name, conjure_ast::Literal> {
    let mut conjure_solutions: HashMap<conjure_ast::Name, conjure_ast::Literal> = HashMap::new();
    for (minion_name, minion_const) in solutions.into_iter() {
        let conjure_const = match minion_const {
            minion_ast::Constant::Bool(x) => conjure_ast::Literal::Bool(x),
            minion_ast::Constant::Integer(x) => conjure_ast::Literal::Int(x),
            _ => crate::bug!("unexpected Minion constant {minion_const:?} for {minion_name}"),
        };

        let conjure_name = parse_name(&minion_name);
        conjure_solutions.insert(conjure_name, conjure_const);
    }
    conjure_solutions
}

fn translate_and_add_represented_values(
    solutions: MinionSolution,
    model_template: Option<&ConjureModel>,
) -> HashMap<conjure_ast::Name, conjure_ast::Literal> {
    // Variables added mid-search are reported in every subsequent solution.
    // The dominance aux variables are internal to the injection machinery and
    // have no Essence counterpart, so drop them before translating.
    let solutions = solutions
        .into_iter()
        .filter(|(name, _)| !name.starts_with(MIDSEARCH_AUX_PREFIX))
        .collect();
    let mut conjure_solutions = translate_solution(solutions);
    if let Some(model_template) = model_template {
        add_represented_decision_values(&mut conjure_solutions, model_template);
    }
    conjure_solutions
}

fn has_explicit_false_constraint(constraints: &[minion_ast::Constraint]) -> bool {
    constraints
        .iter()
        .any(|constraint| matches!(constraint, minion_ast::Constraint::False))
}

impl private::Sealed for Minion {}

impl Minion {
    pub fn new() -> Minion {
        Minion {
            __non_constructable: private::Internal,
            model: None,
            solver_seed: 0,
            timeout: None,
            variable_order: None,
            value_order: None,
            dominance_expression: None,
            dominance_model_template: None,
        }
    }

    /// Creates a Minion adaptor with an optional value-order override.
    pub fn with_value_order(value_order: Option<MinionValueOrder>) -> Minion {
        Self::with_search_orders(None, value_order)
    }

    /// Creates a Minion adaptor with optional variable- and value-order overrides.
    pub fn with_search_orders(
        variable_order: Option<MinionVariableOrder>,
        value_order: Option<MinionValueOrder>,
    ) -> Minion {
        Minion {
            __non_constructable: private::Internal,
            model: None,
            solver_seed: 0,
            timeout: None,
            variable_order,
            value_order,
            dominance_expression: None,
            dominance_model_template: None,
        }
    }

    /// Sets the seed used by Minion's random search behaviour.
    pub fn with_solver_seed(mut self, solver_seed: u32) -> Minion {
        self.solver_seed = solver_seed;
        self
    }

    /// Sets a wall-clock limit for the complete solver run.
    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Minion {
        self.timeout = timeout;
        self
    }
}

impl Default for Minion {
    fn default() -> Self {
        Minion::new()
    }
}

impl Minion {
    /// Run one search against the translated model. The optimisation and
    /// satisfaction phases share a timeout and all the search settings.
    fn search(
        &self,
        model: MinionModel,
        budget: SolveTimeBudget,
        mut callback: impl FnMut(HashMap<Name, conjure_ast::Literal>) -> bool,
    ) -> Result<SolveSuccess, SolverError> {
        if budget.expired() {
            return Ok(SolveSuccess {
                stats: SolverStats::default(),
                status: Incomplete(Timeout),
            });
        }
        let mut any_solutions = false;
        let mut user_terminated = false;
        let dominance_expression = self.dominance_expression.clone();
        let dominance_model_template = self.dominance_model_template.clone();
        let mut midsearch_error: Option<SolverError> = None;
        let base_model = &model;
        let has_no_minion_vars = base_model.named_variables.get_variable_order().is_empty();
        let has_false_constraint = has_explicit_false_constraint(&base_model.constraints);
        let model_template = dominance_model_template.as_ref();
        let mut known_var_names = base_model
            .named_variables
            .get_variable_order()
            .into_iter()
            .collect::<HashSet<_>>();
        let mut next_midsearch_aux_var_id = 0usize;
        let mut solution_ordinal = 0usize;

        let (var_order, randomise_order) = match self.variable_order {
            Some(order) => order.to_minion(),
            None => (VarOrder::default(), false),
        };

        let solver_ctx = match run_minion_midsearch_with_options(
            model,
            RunOptions {
                seed: Some(self.solver_seed),
                var_order,
                randomise_order,
                val_order: self.value_order.map_or_else(ValOrder::default, Into::into),
                preprocess: minion_preprocessing_level().into(),
                time_limit: budget.remaining().map(wall_time_limit),
                ..Default::default()
            },
            Box::new(|midctx, solutions| {
                any_solutions = true;
                solution_ordinal += 1;
                let conjure_solutions =
                    translate_and_add_represented_values(solutions, model_template);

                let continue_search = callback(conjure_solutions.clone());
                if !continue_search {
                    user_terminated = true;
                    return false;
                }

                if let Err(err) = add_dominance_constraints_for_solution(
                    midctx,
                    dominance_expression.as_ref(),
                    dominance_model_template.as_ref(),
                    &conjure_solutions,
                    &mut known_var_names,
                    &mut next_midsearch_aux_var_id,
                    solution_ordinal,
                ) {
                    midsearch_error = Some(err);
                    return false;
                }

                true
            }),
        ) {
            Ok(solver_ctx) => solver_ctx,
            Err(MinionError::RuntimeError(RuntimeError::Timeout)) => {
                return Ok(SolveSuccess {
                    stats: SolverStats::default(),
                    status: Incomplete(Timeout),
                });
            }
            Err(err) => return Err(minion_error_to_solver_error(err)),
        };

        if let Some(err) = midsearch_error {
            return Err(err);
        }

        if !any_solutions && has_no_minion_vars && !has_false_constraint {
            any_solutions = true;
            let conjure_solutions =
                translate_and_add_represented_values(MinionSolution::new(), model_template);
            if !callback(conjure_solutions) {
                user_terminated = true;
            }
        }

        let status = if user_terminated {
            Incomplete(UserTerminated)
        } else if any_solutions {
            Complete(HasSolutions)
        } else {
            Complete(NoSolutions)
        };
        Ok(SolveSuccess {
            stats: get_solver_stats(&solver_ctx),
            status,
        })
    }
}

impl SolverAdaptor for Minion {
    fn solve_with_ties(
        &mut self,
        callback: SolverCallback,
        on_tie: Option<SolverCallback>,
        _: private::Internal,
    ) -> Result<SolveSuccess, SolverError> {
        use minion_ast::{Constraint, Var};
        let model = self
            .model
            .take()
            .expect("Minion model loaded before solving");
        let budget = SolveTimeBudget::new(self.timeout);
        let (Some(optimise), Some(on_tie)) = (model.optimise.as_ref(), on_tie) else {
            return self.search(model, budget, callback);
        };
        let Var::NameRef(ref name) = optimise.var else {
            return Err(SolverError::ModelInvalid(
                "expected a normalised objective variable".into(),
            ));
        };
        let objective = parse_name(name);
        let mut value = None;
        let mut result = self.search(model.clone(), budget, |solution| {
            value = solution.get(&objective).cloned();
            callback(solution)
        })?;
        if result.status != Complete(HasSolutions) {
            return Ok(result);
        }
        let Some(conjure_ast::Literal::Int(best)) = value else {
            return Err(SolverError::Runtime(
                "missing integer objective in Minion solution".into(),
            ));
        };

        // All the original constraints, including definedness of the
        // objective, still apply. Only the optimisation directive changes.
        let mut fixed = model;
        let var = fixed.optimise.take().expect("checked above").var;
        fixed
            .constraints
            .push(Constraint::Eq(var, Var::ConstantAsVar(best)));
        let ties = self.search(fixed, budget, on_tie)?;
        result.stats.nodes = result.stats.nodes.zip(ties.stats.nodes).map(|(a, b)| a + b);
        result.status = ties.status;
        Ok(result)
    }

    fn solve_mut(
        &mut self,
        callback: SolverMutCallback,
        _: private::Internal,
    ) -> Result<SolveSuccess, SolverError> {
        Err(OpNotImplemented("solve_mut".into()))
    }

    fn load_model(&mut self, model: ConjureModel, _: private::Internal) -> Result<(), SolverError> {
        if !model.sat_decisions().is_empty() {
            return Err(SolverError::ModelFeatureNotSupported(
                "SAT encoding decisions must be loaded by the SAT adaptor".into(),
            ));
        }
        self.dominance_expression = model.dominance.as_ref().map(|expr| match expr {
            Expression::DominanceRelation(_, inner) => inner.as_ref().clone(),
            _ => expr.clone(),
        });
        self.dominance_model_template = self.dominance_expression.as_ref().map(|_| model.clone());
        self.model = Some(model_to_minion(model)?);
        Ok(())
    }

    fn get_family(&self) -> SolverFamily {
        SolverFamily::Minion
    }

    fn get_name(&self) -> &'static str {
        "minion"
    }

    fn write_solver_input_file(
        &self,
        writer: &mut Box<dyn std::io::Write>,
    ) -> Result<(), std::io::Error> {
        let model = self.model.as_ref().expect("Minion solver adaptor should have a model as write_solver_input_file should only be called in the LoadedModel state.");
        minion_sys::print::write_minion_file(writer, model)
    }
}

#[allow(clippy::unwrap_used)]
fn get_solver_stats(solver_ctx: &minion_sys::SolverContext) -> SolverStats {
    SolverStats {
        nodes: solver_ctx
            .get_from_table("Nodes".into())
            .map(|x| x.parse::<u64>().unwrap()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_timeout_is_reported_as_incomplete_search() {
        let mut minion = Minion::new().with_timeout(Some(Duration::ZERO));
        minion.model = Some(MinionModel::new());

        let result = minion
            .solve(Box::new(|_| true), private::Internal)
            .expect("a timeout is a non-crashing incomplete search");

        assert_eq!(result.status, Incomplete(Timeout));
    }
}
