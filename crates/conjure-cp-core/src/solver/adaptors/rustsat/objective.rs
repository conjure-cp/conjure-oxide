//! Retain native bound encoders while an objective improves.
use std::collections::BTreeMap;

use rustsat::{
    encodings::pb::{BoundUpper, BoundUpperIncremental, DynamicPolyWatchdog, GeneralizedTotalizer},
    instances::{Cnf, SatInstance},
    types::{Assignment, Lit, TernaryVal},
};

use super::decisions::{EncodingCache, compile_objective_terms, objective_comparison};
use crate::{
    ast::{
        Name, SatEncodingDecision,
        sat_decision::{EncodingSelection, IntegerRelation, PbEncoding, SatIntegerView},
    },
    solver::SolverError,
};

// Each instance owns a fixed input set. Tightening extends its existing bound encoding.
enum UpperEncoder {
    Totalizer(GeneralizedTotalizer),
    Watchdog(DynamicPolyWatchdog),
    OneShot,
}

/// Solve-time objective state, separate from the semantic model decision.
pub(super) struct CompiledObjective {
    minimise: bool,
    constant: i128,
    positive: Vec<(Lit, usize)>,
    value: SatIntegerView,
    selection: EncodingSelection<PbEncoding>,
    encoder: UpperEncoder,
}

impl CompiledObjective {
    /// Compile the actual-value view and construct a lazy native upper-bound encoder.
    pub(super) fn new(
        decision: &SatEncodingDecision,
        instance: &mut SatInstance,
        variables: &mut BTreeMap<Name, Lit>,
        cache: &mut EncodingCache,
    ) -> Result<Self, SolverError> {
        let SatEncodingDecision::Objective {
            minimise,
            value,
            encoding,
        } = decision
        else {
            return Err(SolverError::ModelInvalid(
                "Expected an objective decision".into(),
            ));
        };
        let selection = encoding.clone().ok_or_else(|| {
            SolverError::ModelInvalid("Unresolved objective PB encoding decision".into())
        })?;
        let (constant, positive) =
            compile_objective_terms(value, *minimise, instance, variables, cache)?;
        // Use the shared digit comparator for binary words and binary-adder sums.
        // Its arithmetic gates survive successive improvements in the encoding cache.
        let mut digits = 0usize;
        let binary_word = positive.iter().all(|(_, weight)| {
            let distinct = weight.is_power_of_two() && digits & weight == 0;
            digits |= weight;
            distinct
        });
        let encoder = if binary_word || selection.algorithm == PbEncoding::RustsatBinaryAdder {
            UpperEncoder::OneShot
        } else {
            match selection.algorithm {
                PbEncoding::RustsatGeneralizedTotalizer => {
                    UpperEncoder::Totalizer(positive.iter().copied().collect())
                }
                PbEncoding::RustsatDynamicPolyWatchdog => {
                    UpperEncoder::Watchdog(positive.iter().copied().collect())
                }
                PbEncoding::RustsatBinaryAdder
                | PbEncoding::PindakaasBdd
                | PbEncoding::PindakaasSwc => UpperEncoder::OneShot,
            }
        };
        Ok(Self {
            minimise: *minimise,
            constant,
            positive,
            value: value.clone(),
            selection,
            encoder,
        })
    }

    /// Cost in the non-negative, minimised representation used by the encoders.
    pub(super) fn cost(&self, solution: &Assignment) -> usize {
        self.positive
            .iter()
            .filter(|(literal, _)| solution.lit_value(*literal) == TernaryVal::True)
            .map(|(_, weight)| *weight)
            .sum()
    }

    /// Require a strict improvement until the solver proves that none exists.
    /// Then replace the strict bound with equality to enumerate the ties.
    pub(super) fn bound(
        &mut self,
        current: usize,
        fixed: bool,
        instance: &mut SatInstance,
        variables: &mut BTreeMap<Name, Lit>,
        cache: &mut EncodingCache,
    ) -> Result<Vec<Lit>, SolverError> {
        // Even for cost zero the impossible strict bound has to be temporary.
        if fixed || current == 0 || matches!(self.encoder, UpperEncoder::OneShot) {
            let cost = self.constant + current as i128;
            let actual = if self.minimise { cost } else { -cost };
            let bound = i64::try_from(actual - i128::from(self.value.constant)).map_err(|_| {
                SolverError::ModelInvalid("Objective bound exceeds the library range".into())
            })?;
            let relation = if fixed {
                IntegerRelation::Equal
            } else if self.minimise {
                IntegerRelation::Less
            } else {
                IntegerRelation::Greater
            };
            return Ok(vec![objective_comparison(
                &self.value,
                relation,
                bound,
                self.selection.algorithm,
                instance,
                variables,
                cache,
            )?]);
        }
        let bound = current - 1;
        let mut cnf = Cnf::new();
        macro_rules! tighten {
            ($encoder:expr) => {{
                $encoder
                    .encode_ub_change(bound..=bound, &mut cnf, instance.var_manager_mut())
                    .map_err(|error| {
                        SolverError::Runtime(format!(
                            "Incremental objective encoding failed: {error}"
                        ))
                    })?;
                $encoder.enforce_ub(bound).map_err(|error| {
                    SolverError::Runtime(format!("Incremental objective bound failed: {error}"))
                })?
            }};
        }
        let units = match &mut self.encoder {
            UpperEncoder::Totalizer(encoder) => tighten!(encoder),
            UpperEncoder::Watchdog(encoder) => tighten!(encoder),
            UpperEncoder::OneShot => {
                crate::bug!("one-shot objective reached incremental bound tightening")
            }
        };
        for clause in cnf {
            instance.add_clause(clause);
        }
        // Enforcement literals are transient: DPW control bits can change between bounds.
        Ok(units)
    }
}
