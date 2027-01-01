//! Functions for converting from a Conjure Model to assertions in Z3.
//!
//! Conversions are mostly 1-to-1 since any rewriting was done previously using rules.
//! We recursively transform the AST bottom-up, returning the requested AST type (e.g. Bool, Int)
//! or an error.
//!
//! "Dynamic" or "AST" is used to describe generic Z3 AST values. "Expression" means
//! a Conjure Oxide [`Expression`] type.

use crate::collections::{HashSet, HashSetExt};

use itertools::Itertools;
use z3::ast::*;
use z3::{Solver, Sort, SortKind, Symbol};

use super::IntTheory;
use super::helpers::*;
use super::store::SymbolStore;

use crate::ast::*;
use crate::solver::{SolverError, SolverResult};
use crate::{Model, bug};

/// Converts the given variables and constraints to assertions by mutating the given model.
///
/// SMT does not use bounded domains the same way Conjure Oxide does; for example integers
/// domains are unbounded. For this reason, additional assertions are made to keep these
/// variables within their domains.
pub fn load_model_impl(
    store: &mut SymbolStore,
    solver: &mut Solver,
    symbols: &SymbolTable,
    model: &[Expression],
) -> SolverResult<()> {
    for (name, decl) in symbols.iter_local() {
        let Some(var) = decl.as_find() else {
            // Ignore lettings, etc
            continue;
        };
        if !decl.reprs().is_empty() {
            // This variable has a structured representation; ignore the source variable.
            continue;
        }
        if !symbols
            .representations_for(name)
            .is_none_or(|reps| reps.is_empty())
        {
            // This variable has representations; ignore it
            continue;
        }
        let (sym, ast, restriction) = var_to_ast(name, &var, int_theory_for(decl))?;
        store.insert(name.clone(), (decl.resolved_domain().unwrap(), ast, sym));
        // findAux variables are part of the model, but a different assignment of one is not a
        // different solution.
        if !decl.is_find_auxiliary() {
            store.block_solutions_on(name.clone());
        }
        solver.assert(restriction);
    }
    let mut lettings = HashSet::new();
    for expr in model.iter() {
        let bool: Bool = expr_to_ast(store, &mut lettings, expr)?;
        solver.assert(bool);
    }
    Ok(())
}

/// The integer theory a declaration's variable should be created in.
///
/// The `lia` and `bv` representations do not decompose the variable -- they leave one variable of
/// the same domain -- so the choice they record is read back here, off the declaration they were
/// initialised for. Anything with no such representation gets the default theory.
fn int_theory_for(decl: &DeclarationPtr) -> IntTheory {
    let source = decl.source().clone();
    let Some(source) = source else {
        return IntTheory::default();
    };
    source
        .reprs()
        .iter()
        .find_map(|(_, state)| IntTheory::from_repr_short_name(state.rule().short_name()))
        .unwrap_or_default()
}

/// Returns the AST representation of the variable as well as a boolean assertion which restricts
/// it to the input variable's domain since most Z3 sorts are unbounded.
fn var_to_ast(
    name: &Name,
    var: &DecisionVariable,
    ints: IntTheory,
) -> SolverResult<(Symbol, Dynamic, Bool)> {
    let sym = name_to_symbol(name)?;
    let dom = var
        .domain_of()
        .resolve()
        .unwrap_or_else(|e| bug!("could not resolve domain for {name}: {e}"));
    let (sort, restrict_fn) = domain_to_sort(dom.as_ref(), ints)?;
    let new_const = Dynamic::new_const(sym.clone(), &sort);

    let restriction = (restrict_fn)(&new_const);
    Ok((sym, new_const, restriction))
}

/// Converts a Conjure Oxide Expression to an AST node for Z3.
/// The generic type parameter lets us cast the result to a specific return type.
///
/// A letting can still name a scalar expression. For example, once the
/// denominator is known to be non-zero, a division can be left in the
/// declaration. Convert it in place, using `lettings` to reject cycles.
fn expr_to_ast<Out>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    expr: &Expression,
) -> SolverResult<Out>
where
    Out: TryFrom<Dynamic, Error: std::fmt::Display>,
{
    if let Expression::Atomic(_, Atom::Reference(reference)) = expr
        && let Some(body) = reference
            .with_alias_body(|body| {
                (!matches!(body, Expression::Atomic(..))
                    && matches!(
                        body.try_return_type(),
                        Some(ReturnType::Bool | ReturnType::Int)
                    ))
                .then(|| body.clone())
            })
            .flatten()
    {
        let id = reference.id();
        if !lettings.insert(id.clone()) {
            return Err(SolverError::ModelInvalid(format!(
                "cyclic value letting '{}' in a Z3 constraint",
                reference.name()
            )));
        }
        let ast: SolverResult<Dynamic> = expr_to_ast(store, lettings, &body);
        lettings.remove(&id);
        return ast?.try_into().map_err(|err| {
            SolverError::ModelInvalid(format!(
                "expression has incorrect type for conversion: {err}"
            ))
        });
    }

    let ast = match expr {
        Expression::Atomic(_, atom) => atom_to_ast(store, atom),

        // Equality is part of the SMT core theory (anything can be compared)
        // Some types (matrices, sets) must be compared element-wise, since the SMT solver can
        //  always extend them to make them technically eq/neq in "SMT land", but not in "Oxide land"
        // This is done during rewriting by rules which unwrap Eq/Neqs over these types
        //
        // The two sides can be in different integer theories -- that is what a `lia`/`bv`
        // channelling constraint looks like -- so they are brought into a common one first.
        Expression::Eq(_, a, b) => {
            let [a, b] = aligned_operands(store, lettings, [a.as_ref(), b.as_ref()])?;
            Ok(a.eq(b).into())
        }
        Expression::Neq(_, a, b) => {
            let [a, b] = aligned_operands(store, lettings, [a.as_ref(), b.as_ref()])?;
            Ok(a.ne(b).into())
        }

        // === Boolean Expressions ===
        Expression::Not(_, a) => unary_op(store, lettings, a, |a: Bool| a.not()),
        Expression::Imply(_, a, b) => {
            binary_op(store, lettings, a, b, |a: Bool, b: Bool| a.implies(b))
        }
        Expression::Iff(_, a, b) => binary_op(store, lettings, a, b, |a: Bool, b: Bool| a.iff(b)),
        Expression::Or(_, a) => list_op(store, lettings, a, |asts: &[Bool]| Bool::or(asts)),
        Expression::And(_, a) => list_op(store, lettings, a, |asts: &[Bool]| Bool::and(asts)),

        // === Expressions over integers ===
        // Which theory each of these lands in is decided by the operands, not by a setting: a
        // variable represented as a bit-vector drags the operation into the bit-vector theory,
        // and everything else in the operation is converted to match.
        Expression::Neg(_, a) => int_unary_op(
            store,
            lettings,
            a,
            |a: Int| a.unary_minus(),
            |a: BV| a.bvneg(),
        ),
        Expression::Abs(_, a) => int_unary_op(
            store,
            lettings,
            a,
            |a: Int| a.lt(Int::from(0)).ite(&a.unary_minus(), &a),
            |a: BV| a.bvslt(BV::from_i64(0, BV_SIZE)).ite(&a.bvneg(), &a),
        ),
        // A Boolean has no theory of its own to follow, so this always produces a mathematical
        // integer; an enclosing bit-vector operation converts it along with everything else.
        Expression::ToInt(_, a) => unary_op(store, lettings, a, |a: Bool| {
            a.ite(&Int::from(1), &Int::from(0))
        }),

        // Z3 rounds division down for positive divisors. Negating both operands
        // preserves the quotient and gives the same rounding for negative divisors.
        Expression::SafeDiv(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| {
                let negative = b.lt(0);
                let numerator = negative.ite(&a.unary_minus(), &a);
                let denominator = negative.ite(&b.unary_minus(), &b);
                b.eq(0).ite(&Int::from(0), &numerator.div(denominator))
            },
            bv_floor_div,
        ),
        Expression::SafeMod(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| {
                // A nonzero Euclidean remainder lies in (0, |b|). For b < 0,
                // adding b gives the congruent remainder in (b, 0).
                let r = a.modulo(&b);
                let remainder = Bool::and(&[b.lt(0), r.ne(0)]).ite(&Int::add(&[&r, &b]), &r);
                b.eq(0).ite(&Int::from(0), &remainder)
            },
            |a: BV, b: BV| {
                let zero = BV::from_i64(0, BV_SIZE);
                b.eq(&zero).ite(&zero, &a.bvsmod(b))
            },
        ),
        Expression::Gt(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| a.gt(b),
            |a: BV, b: BV| a.bvsgt(b),
        ),
        Expression::Lt(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| a.lt(b),
            |a: BV, b: BV| a.bvslt(b),
        ),
        Expression::Geq(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| a.ge(b),
            |a: BV, b: BV| a.bvsge(b),
        ),
        Expression::Leq(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| a.le(b),
            |a: BV, b: BV| a.bvsle(b),
        ),
        Expression::PairwiseSum(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| Int::add(&[a, b]),
            |a: BV, b: BV| a.bvadd(b),
        ),
        Expression::PairwiseProduct(_, a, b) => int_binary_op(
            store,
            lettings,
            a,
            b,
            |a: Int, b: Int| Int::mul(&[a, b]),
            |a: BV, b: BV| a.bvmul(b),
        ),

        // Bit-vectors have no n-ary addition, so the list is folded pairwise here rather than
        // being rewritten into `PairwiseSum` chains beforehand.
        Expression::Sum(_, a) => int_list_op(
            store,
            lettings,
            a,
            |asts: &[Int]| Int::add(asts),
            |asts: &[BV]| fold_bvs(asts, |a, b| a.bvadd(b)),
        ),
        Expression::Product(_, a) => int_list_op(
            store,
            lettings,
            a,
            |asts: &[Int]| Int::mul(asts),
            |asts: &[BV]| fold_bvs(asts, |a, b| a.bvmul(b)),
        ),

        // Exponentiation has no bit-vector counterpart in Z3, so this one stays integer-only.
        Expression::SafePow(_, a, b) => {
            let mut integer = |operand: &Expression| {
                coerce_to(expr_to_ast(store, lettings, operand)?, Some(IntTheory::Lia))
                    .as_int()
                    .ok_or_else(|| {
                        SolverError::ModelInvalid(format!("expected an integer operand: {operand}"))
                    })
            };
            let base = integer(a)?;
            let exponent = integer(b)?;
            let value = if let Some((_, upper)) = bv_bounds(b, &mut HashSet::new()) {
                bounded_power(&base, &exponent, upper)
            } else {
                let power: Dynamic = base.power(&exponent).into();
                // Older Z3 versions give integer exponentiation a real result sort.
                power
                    .as_int()
                    .or_else(|| power.as_real().map(|r| r.to_int()))
                    .expect("integer exponentiation has an arithmetic result")
            };
            let valid = Bool::and(&[exponent.ge(0), Bool::or(&[base.ne(0), exponent.ne(0)])]);
            Ok(valid.ite(&value, &Int::from(0)).into())
        }

        // === Expressions involving matrices ===
        // A matrix literal becomes a Z3 array, which is what makes indexing one by a variable
        // work. Components-represented matrices are rebuilt as literal lists during rewriting, so
        // this is the path a variable index into them takes.
        Expression::AbstractLiteral(_, AbstractLiteral::Matrix(elements, index_domain)) => {
            matrix_literal_to_array(store, lettings, elements, index_domain)
        }
        Expression::SafeIndex(_, m, idxs) => {
            let arr: Dynamic = expr_to_ast(store, lettings, m)?;
            slice_op(store, lettings, idxs, move |idxs: &[Dynamic]| {
                idxs.iter().fold(arr, |cur_arr, idx| {
                    // Array indices are always in the integer theory, whatever the elements are.
                    let idx = coerce_to(idx.clone(), Some(IntTheory::Lia));
                    cur_arr.as_array().unwrap().select(&idx)
                })
            })
        }
        // `allDifferent` itself never reaches here: the rules turn it into either this native
        // form or an explicit encoding, and which one is a modelling choice.
        Expression::SmtDistinct(_, a) => {
            let elements = list_elements(a)?;
            let refs: Vec<&Expression> = elements.iter().collect();
            let asts = aligned_operand_vec(store, lettings, &refs)?;
            Ok(Dynamic::distinct(&asts).into())
        }

        // === Expressions involving sets
        Expression::In(_, x, s) => {
            binary_op(store, lettings, x, s, |x: Dynamic, s: Set| s.member(&x))
        }

        _ => Err(SolverError::ModelFeatureNotImplemented(format!(
            "expression type not implemented: {expr}"
        ))),
    }?;

    if matches!(ast.sort_kind(), SortKind::Bv)
        && !matches!(expr, Expression::Atomic(..) | Expression::SafeIndex(..))
    {
        require_bv_bounds(expr)?;
    }

    ast.try_into().map_err(|err| {
        SolverError::ModelInvalid(format!(
            "expression has incorrect type for conversion: {err}"
        ))
    })
}

/// Builds a Z3 array holding the elements of a matrix literal at their index-domain positions.
///
/// Entries outside the literal keep the array's default value; the model only ever reads positions
/// the index domain allows, which `SafeIndex` has already restricted by this point.
fn matrix_literal_to_array(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    elements: &[Expression],
    index_domain: &DomainPtr,
) -> SolverResult<Dynamic> {
    let asts: Vec<Dynamic> = elements
        .iter()
        .map(|element| expr_to_ast(store, lettings, element))
        .collect::<SolverResult<_>>()?;

    let Some(_) = asts.first() else {
        return Err(SolverError::ModelFeatureNotImplemented(
            "cannot build an array from an empty matrix literal".to_owned(),
        ));
    };

    // Elements can come from declarations represented in different theories; give the array one
    // element sort and bring them all to it, exactly as an operation over them would.
    let target = asts
        .iter()
        .filter_map(int_theory_of)
        .fold(None, |acc, theory| match (acc, theory) {
            (Some(IntTheory::Bv), _) | (_, IntTheory::Bv) => Some(IntTheory::Bv),
            _ => Some(IntTheory::Lia),
        });
    let asts: Vec<Dynamic> = asts
        .into_iter()
        .zip(elements)
        .map(|(ast, expr)| checked_coerce_to(ast, target, expr))
        .collect::<SolverResult<_>>()?;

    // A plain list is written with an implied, unbounded index domain (`int(1..)`), which cannot
    // be enumerated; its positions are simply one per element.
    let indices = index_domain
        .resolve()
        .ok()
        .and_then(|domain| domain_to_ast_vec(IntTheory::Lia, domain.as_ref()).ok())
        .filter(|indices| indices.len() == asts.len())
        .unwrap_or_else(|| {
            (1..=asts.len())
                .map(|position| Int::from(position as i64).into())
                .collect()
        });

    let index_sort = indices
        .first()
        .map(|index| index.get_sort())
        .unwrap_or_else(Sort::int);

    let mut array = Array::const_array(&index_sort, &asts[0]);
    for (index, value) in indices.iter().zip(asts.iter()) {
        array = array.store(index, value);
    }
    Ok(array.into())
}

/// Floored bit-vector division, matching Essence's `/`.
///
/// `bvsdiv` truncates toward zero, so it is one too high whenever the operands have opposite signs
/// and the division has a nonzero remainder.
fn bv_floor_div(a: BV, b: BV) -> BV {
    let zero = BV::from_i64(0, BV_SIZE);
    let one = BV::from_i64(1, BV_SIZE);
    let truncated = a.bvsdiv(&b);
    let remainder = a.bvsrem(&b);
    let signs_differ = a.bvslt(&zero).xor(b.bvslt(&zero));
    let inexact = remainder.eq(&zero).not();
    let quotient = Bool::and(&[signs_differ, inexact]).ite(&truncated.bvsub(&one), &truncated);
    b.eq(&zero).ite(&zero, &quotient)
}

/// Raises an integer to a bounded non-negative exponent by repeated squaring.
/// Z3 can return unknown for its native power operator with a symbolic exponent.
fn bounded_power(base: &Int, exponent: &Int, mut upper: i32) -> Int {
    let mut result = Int::from(1);
    let mut factor = base.clone();
    let mut remaining = exponent.clone();
    while upper > 0 {
        result = remaining.modulo(2).eq(1).ite(&(&result * &factor), &result);
        upper /= 2;
        if upper > 0 {
            factor = &factor * &factor;
            remaining = remaining.div(2);
        }
    }
    result
}

/// Folds a non-empty slice of bit-vectors with a binary operation.
fn fold_bvs(asts: &[BV], op: impl Fn(BV, BV) -> BV) -> BV {
    asts.iter()
        .cloned()
        .reduce(op)
        .unwrap_or_else(|| BV::from_i64(0, BV_SIZE))
}

/// The integer theory an already-converted AST is in, if it is an integer at all.
fn int_theory_of(ast: &Dynamic) -> Option<IntTheory> {
    match ast.sort_kind() {
        SortKind::Int => Some(IntTheory::Lia),
        SortKind::Bv => Some(IntTheory::Bv),
        _ => None,
    }
}

/// Converts an integer AST into `theory`, leaving non-integers and already-matching ASTs alone.
///
/// This is what makes a `lia`/`bv` channelling constraint expressible, and what lets an operation
/// take operands whose declarations were represented in different theories.
fn coerce_to(ast: Dynamic, theory: Option<IntTheory>) -> Dynamic {
    match (theory, ast.sort_kind()) {
        (Some(IntTheory::Bv), SortKind::Int) => {
            BV::from_int(&ast.as_int().expect("just checked the sort"), BV_SIZE).into()
        }
        (Some(IntTheory::Lia), SortKind::Bv) => {
            Int::from_bv(&ast.as_bv().expect("just checked the sort"), true).into()
        }
        _ => ast,
    }
}

/// Reject possible wrapping rather than adding constraints that would discard valid solutions.
fn require_bv_bounds(expr: &Expression) -> SolverResult<()> {
    if bv_bounds(expr, &mut HashSet::new()).is_some() {
        Ok(())
    } else {
        Err(SolverError::ModelFeatureNotSupported(format!(
            "cannot prove signed 32-bit bit-vector arithmetic is overflow-free: {expr}; use the lia representation"
        )))
    }
}

/// Checked bounds for the arithmetic emitted here. General expression domains are insufficient:
/// division clips unrepresentable results, and some aggregate bounds saturate.
fn bv_bounds(
    expr: &Expression,
    aliases: &mut HashSet<crate::ast::serde::ObjId>,
) -> Option<(i32, i32)> {
    if let Expression::Atomic(_, Atom::Reference(reference)) = expr {
        let id = reference.id();
        if !aliases.insert(id.clone()) {
            return None;
        }
        let result = reference.with_one_binding(|body| bv_bounds(body, aliases));
        aliases.remove(&id);
        if let Some(bounds) = result {
            return bounds;
        }
    }
    let corners = |a: (i32, i32), b: (i32, i32), op: fn(i32, i32) -> Option<i32>| {
        let values = [op(a.0, b.0)?, op(a.0, b.1)?, op(a.1, b.0)?, op(a.1, b.1)?];
        Some((*values.iter().min()?, *values.iter().max()?))
    };
    match expr {
        Expression::Neg(_, a) => {
            let (lo, hi) = bv_bounds(a, aliases)?;
            Some((hi.checked_neg()?, lo.checked_neg()?))
        }
        Expression::Abs(_, a) => {
            let (lo, hi) = bv_bounds(a, aliases)?;
            let (a, b) = (lo.checked_abs()?, hi.checked_abs()?);
            Some((if lo <= 0 && hi >= 0 { 0 } else { a.min(b) }, a.max(b)))
        }
        Expression::PairwiseSum(_, a, b) | Expression::PairwiseProduct(_, a, b) => {
            let op = if matches!(expr, Expression::PairwiseSum(..)) {
                i32::checked_add
            } else {
                i32::checked_mul
            };
            corners(bv_bounds(a, aliases)?, bv_bounds(b, aliases)?, op)
        }
        Expression::Sum(_, a) | Expression::Product(_, a) => {
            let (identity, op) = if matches!(expr, Expression::Sum(..)) {
                (0, i32::checked_add as fn(i32, i32) -> Option<i32>)
            } else {
                (1, i32::checked_mul as fn(i32, i32) -> Option<i32>)
            };
            // Match the BV fold order, checking intermediates as well as the final result.
            list_elements(a)
                .ok()?
                .iter()
                .try_fold((identity, identity), |acc, item| {
                    corners(acc, bv_bounds(item, aliases)?, op)
                })
        }
        Expression::SafeDiv(_, a, b) => {
            let (lo, hi) = bv_bounds(a, aliases)?;
            let (blo, bhi) = bv_bounds(b, aliases)?;
            let mut results = vec![0]; // Safe division also permits a zero divisor.
            for divisor in [blo, bhi, -1, 1]
                .into_iter()
                .filter(|b| *b != 0 && blo <= *b && *b <= bhi)
            {
                for dividend in [lo, hi] {
                    results.push(floor_div(dividend, divisor)?);
                }
            }
            Some((*results.iter().min()?, *results.iter().max()?))
        }
        Expression::SafeMod(_, a, b) => {
            bv_bounds(a, aliases)?;
            let (lo, hi) = bv_bounds(b, aliases)?;
            Some((
                if lo < 0 { lo.checked_add(1)? } else { 0 },
                if hi > 0 { hi.checked_sub(1)? } else { 0 },
            ))
        }
        Expression::SafePow(_, base, exponent) => {
            bv_bounds(base, aliases)?;
            bv_bounds(exponent, aliases)?;
            let (lo, hi) = finite_bv_domain_bounds(expr.domain_of()?)?;
            Some((lo.min(0), hi.max(0)))
        }
        Expression::ToInt(..) => Some((0, 1)),
        Expression::Atomic(..) => finite_bv_domain_bounds(expr.domain_of()?),
        Expression::SafeIndex(_, matrix, _) => {
            if let Expression::Atomic(_, Atom::Reference(reference)) = matrix.as_ref()
                && reference.ptr().as_find().is_some()
            {
                let (element, _) = matrix.domain_of()?.as_matrix()?;
                finite_bv_domain_bounds(element)
            } else {
                let bounds = list_elements(matrix)
                    .ok()?
                    .iter()
                    .map(|item| bv_bounds(item, aliases))
                    .collect::<Option<Vec<_>>>()?;
                Some((
                    bounds.iter().map(|b| b.0).min()?,
                    bounds.iter().map(|b| b.1).max()?,
                ))
            }
        }
        _ => None,
    }
}

/// Return the outer bounds of a finite integer domain.
fn finite_bv_domain_bounds(domain: DomainPtr) -> Option<(i32, i32)> {
    let ground = domain.resolve().ok()?;
    let GroundDomain::Int(ranges, _) = ground.as_ref() else {
        return None;
    };
    let bounds = ranges
        .iter()
        .map(|range| Some((*range.low()?, *range.high()?)))
        .collect::<Option<Vec<_>>>()?;
    Some((
        bounds.iter().map(|b| b.0).min()?,
        bounds.iter().map(|b| b.1).max()?,
    ))
}

/// A mathematical-integer operand must also fit before alignment narrows it to a machine word.
fn checked_coerce_to(
    ast: Dynamic,
    theory: Option<IntTheory>,
    expr: &Expression,
) -> SolverResult<Dynamic> {
    if matches!(
        (theory, ast.sort_kind()),
        (Some(IntTheory::Bv), SortKind::Int)
    ) {
        require_bv_bounds(expr)?;
    }
    Ok(coerce_to(ast, theory))
}

/// Converts every operand and brings any integers among them into a common theory.
///
/// Bit-vectors win: converting a mathematical integer to a machine word is exact for values that
/// fit, whereas the reverse would have to pick a signedness for values that may have wrapped.
fn aligned_operand_vec(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    exprs: &[&Expression],
) -> SolverResult<Vec<Dynamic>> {
    let asts: Vec<Dynamic> = exprs
        .iter()
        .map(|expr| expr_to_ast(store, lettings, expr))
        .collect::<SolverResult<_>>()?;

    let target = asts
        .iter()
        .filter_map(int_theory_of)
        .fold(None, |acc, theory| match (acc, theory) {
            (Some(IntTheory::Bv), _) | (_, IntTheory::Bv) => Some(IntTheory::Bv),
            _ => Some(IntTheory::Lia),
        });

    asts.into_iter()
        .zip(exprs)
        .map(|(ast, expr)| checked_coerce_to(ast, target, expr))
        .collect()
}

/// [`aligned_operand_vec`] for a fixed number of operands.
fn aligned_operands<const N: usize>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    exprs: [&Expression; N],
) -> SolverResult<[Dynamic; N]> {
    let refs: Vec<&Expression> = exprs.to_vec();
    let asts = aligned_operand_vec(store, lettings, &refs)?;
    asts.try_into().map_err(|_| {
        SolverError::ModelInvalid("wrong number of operands after alignment".to_owned())
    })
}

/// Applies whichever of the two operations matches the theory the operand landed in.
fn int_unary_op<OutInt, OutBv>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    a: &Expression,
    lia: impl FnOnce(Int) -> OutInt,
    bv: impl FnOnce(BV) -> OutBv,
) -> SolverResult<Dynamic>
where
    OutInt: Into<Dynamic>,
    OutBv: Into<Dynamic>,
{
    let ast: Dynamic = expr_to_ast(store, lettings, a)?;
    match int_theory_of(&ast) {
        Some(IntTheory::Bv) => Ok((bv)(ast.as_bv().expect("just checked the sort")).into()),
        _ => Ok((lia)(ast.as_int().ok_or_else(|| {
            SolverError::ModelInvalid(format!("expected an integer operand: {a}"))
        })?)
        .into()),
    }
}

/// Applies whichever of the two operations matches the theory the operands were aligned into.
fn int_binary_op<OutInt, OutBv>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    a: &Expression,
    b: &Expression,
    lia: impl FnOnce(Int, Int) -> OutInt,
    bv: impl FnOnce(BV, BV) -> OutBv,
) -> SolverResult<Dynamic>
where
    OutInt: Into<Dynamic>,
    OutBv: Into<Dynamic>,
{
    let [a_ast, b_ast] = aligned_operands(store, lettings, [a, b])?;
    match int_theory_of(&a_ast) {
        Some(IntTheory::Bv) => Ok((bv)(
            a_ast.as_bv().expect("just checked the sort"),
            b_ast.as_bv().expect("aligned with the first operand"),
        )
        .into()),
        _ => {
            let cast = |ast: &Dynamic, expr: &Expression| {
                ast.as_int().ok_or_else(|| {
                    SolverError::ModelInvalid(format!("expected an integer operand: {expr}"))
                })
            };
            Ok((lia)(cast(&a_ast, a)?, cast(&b_ast, b)?).into())
        }
    }
}

/// Applies whichever of the two operations matches the theory the list was aligned into.
fn int_list_op<OutInt, OutBv>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    expr: &Expression,
    lia: impl FnOnce(&[Int]) -> OutInt,
    bv: impl FnOnce(&[BV]) -> OutBv,
) -> SolverResult<Dynamic>
where
    OutInt: Into<Dynamic>,
    OutBv: Into<Dynamic>,
{
    let elements = list_elements(expr)?;
    let refs: Vec<&Expression> = elements.iter().collect();
    let asts = aligned_operand_vec(store, lettings, &refs)?;

    if asts
        .iter()
        .any(|ast| matches!(int_theory_of(ast), Some(IntTheory::Bv)))
    {
        let bvs: Vec<BV> = asts
            .iter()
            .map(|ast| ast.as_bv().expect("the whole list was aligned"))
            .collect();
        return Ok((bv)(&bvs).into());
    }

    let ints: Vec<Int> = asts
        .iter()
        .map(|ast| {
            ast.as_int().ok_or_else(|| {
                SolverError::ModelInvalid(format!("expected integer operands: {expr}"))
            })
        })
        .collect::<SolverResult<_>>()?;
    Ok((lia)(&ints).into())
}

/// Interprets an expression as an AST and returns the result of the given operation over it.
fn unary_op<A, Out>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    a: &Expression,
    op: impl FnOnce(A) -> Out,
) -> SolverResult<Dynamic>
where
    A: TryFrom<Dynamic, Error: std::fmt::Display>,
    Out: Into<Dynamic>,
{
    let a_ast: A = expr_to_ast(store, lettings, a)?;
    Ok((op)(a_ast).into())
}

/// Interprets two expressions as ASTs and returns the result of the given operation over them.
fn binary_op<A, B, Out>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    a: &Expression,
    b: &Expression,
    op: impl FnOnce(A, B) -> Out,
) -> SolverResult<Dynamic>
where
    A: TryFrom<Dynamic, Error: std::fmt::Display>,
    B: TryFrom<Dynamic, Error: std::fmt::Display>,
    Out: Into<Dynamic>,
{
    let a_ast: A = expr_to_ast(store, lettings, a)?;
    let b_ast: B = expr_to_ast(store, lettings, b)?;
    Ok((op)(a_ast, b_ast).into())
}

/// Transforms a list expression into separate ASTs and returns the result of the given operation over them.
fn list_op<A, Out>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    expr: &Expression,
    op: impl FnOnce(&[A]) -> Out,
) -> SolverResult<Dynamic>
where
    A: TryFrom<Dynamic, Error: std::fmt::Display>,
    Out: Into<Dynamic>,
{
    let exprs = list_elements(expr)?;

    slice_op(store, lettings, &exprs, op)
}

/// Extracts the elements of a list-like expression.
///
/// Besides literal lists, this also supports slice expressions such as `x[..]`
/// by expanding them to explicit indexing expressions.
/// TODO: Consider moving this out of the smt solver adaptor, it'll be more generally useful.
fn list_elements(expr: &Expression) -> SolverResult<Vec<Expression>> {
    if let Some(exprs) = expr.clone().into_list() {
        return Ok(exprs);
    }

    // `unwrap_list` only recognises a matrix whose index domain is the implied `int(1..)`. The
    // operations that reach here -- sums, conjunctions, `distinct` -- care about the elements and
    // not where they are indexed from, and a matrix rebuilt from its components keeps the index
    // domain it was declared with, so take those elements too.
    if let Expression::AbstractLiteral(_, AbstractLiteral::Matrix(elements, _)) = expr {
        return Ok(elements.clone());
    }

    let Expression::SafeSlice(_, subject, indices) = expr else {
        return Err(SolverError::ModelFeatureNotImplemented(format!(
            "inner expression must be a list: {expr}"
        )));
    };

    let subject_domain = subject
        .domain_of()
        .and_then(|d| d.resolve().ok())
        .ok_or_else(|| {
            SolverError::ModelFeatureNotImplemented(format!(
                "cannot resolve domain of sliced expression: {expr}"
            ))
        })?;

    let GroundDomain::Matrix(_, index_domains, _) = subject_domain.as_ref() else {
        return Err(SolverError::ModelFeatureNotImplemented(format!(
            "slice subject must have matrix domain: {expr}"
        )));
    };

    if index_domains.len() != indices.len() {
        return Err(SolverError::ModelInvalid(format!(
            "slice has wrong number of indices: {expr}"
        )));
    }

    let index_options: SolverResult<Vec<Vec<Expression>>> = indices
        .iter()
        .zip(index_domains.iter())
        .map(|(idx, dom)| match idx {
            Some(idx_expr) => Ok(vec![idx_expr.clone()]),
            None => {
                let vals = dom.values().map_err(|_| {
                    SolverError::ModelFeatureNotImplemented(format!(
                        "slice index domain is not finite/enumerable: {dom}"
                    ))
                })?;
                Ok(vals
                    .map(|lit| Expression::Atomic(Metadata::new(), Atom::Literal(lit)))
                    .collect_vec())
            }
        })
        .collect();

    let index_options = index_options?;

    Ok(index_options
        .into_iter()
        .multi_cartesian_product()
        .map(|concrete_idxs| Expression::SafeIndex(Metadata::new(), subject.clone(), concrete_idxs))
        .collect())
}

/// Transforms a slice of expressions into ASTs and returns the result of the given operation over it.
fn slice_op<A, Out>(
    store: &SymbolStore,
    lettings: &mut HashSet<crate::ast::serde::ObjId>,
    exprs: &[Expression],
    op: impl FnOnce(&[A]) -> Out,
) -> SolverResult<Dynamic>
where
    A: TryFrom<Dynamic, Error: std::fmt::Display>,
    Out: Into<Dynamic>,
{
    // Result implements FromIter, collecting into either the full collection or an error
    let asts_res: SolverResult<Vec<_>> = exprs
        .iter()
        .map(|e| expr_to_ast(store, lettings, e))
        .collect();
    let asts = asts_res?;

    Ok((op)(asts.as_slice()).into())
}
