use conjure_cp::ast::{Atom, Expression as Expr, SATIntEncoding, SymbolTable};
use conjure_cp::rule_engine::{
    ApplicationError, ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect,
    register_rule,
};

use crate::types::int::{
    IntBinaryOffset, IntBinaryRank, IntBinarySignMagnitude, IntBinaryTwosComplement,
};

/// Normalise logarithmic SAT integer operands to a common bit width.
pub(super) fn validate_log_int_operands(
    exprs: Vec<Expr>,
    bit_count: Option<u32>,
) -> Result<Vec<Vec<Expr>>, ApplicationError> {
    let mut out: Vec<Vec<Expr>> = exprs
        .into_iter()
        .map(|expr| match expr {
            Expr::SATInt(_, SATIntEncoding::Log, inner, _) => {
                inner.as_ref().clone().into_list().ok_or(RuleNotApplicable)
            }
            _ => Err(RuleNotApplicable),
        })
        .collect::<Result<_, _>>()?;

    let max_len = bit_count
        .map(|bits| bits as usize)
        .unwrap_or_else(|| out.iter().map(Vec::len).max().unwrap_or(0));
    for bits in &mut out {
        if bits.len() < max_len {
            if let Some(last) = bits.last().cloned() {
                bits.resize(max_len, last);
            }
        } else {
            bits.truncate(max_len);
        }
    }
    Ok(out)
}

/// Replace a log-represented reference with its bit vector.
#[register_rule("SAT", 9500, [Atomic])]
fn integer_decision_representation_log(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return Err(RuleNotApplicable);
    };
    let state = reference
        .get_repr_as::<IntBinaryTwosComplement>()
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(state.sat_int_expr()))
}

/// Number of bits needed for a signed value, including wide product bounds.
pub(in crate::backends::sat) fn bit_magnitude(value: impl Into<i64>) -> usize {
    let value = value.into();
    let magnitude = if value < 0 { !value } else { value };
    (1 + i64::BITS - magnitude.leading_zeros()) as usize
}

/// Sign-extend the shorter of two bit vectors to the length of the longer one.
pub(super) fn match_bits_length(mut lhs: Vec<Expr>, mut rhs: Vec<Expr>) -> (Vec<Expr>, Vec<Expr>) {
    if lhs.len() < rhs.len() {
        lhs.resize(rhs.len(), lhs.last().cloned().unwrap());
    } else if rhs.len() < lhs.len() {
        rhs.resize(lhs.len(), rhs.last().cloned().unwrap());
    }
    (lhs, rhs)
}

/// Materialise unsigned codes without treating rank as the semantic numeric value.
#[register_rule("SAT", 9500, [Atomic])]
fn integer_decision_representation_unsigned(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return Err(RuleNotApplicable);
    };
    let represented = if let Some(state) = reference.get_repr_as::<IntBinaryOffset>() {
        state.sat_int_expr()
    } else if let Some(state) = reference.get_repr_as::<IntBinaryRank>() {
        state.sat_int_expr()
    } else if let Some(state) = reference.get_repr_as::<IntBinarySignMagnitude>() {
        state.sat_int_expr()
    } else {
        return Err(RuleNotApplicable);
    };
    Ok(RuleEffect::pure(represented))
}
