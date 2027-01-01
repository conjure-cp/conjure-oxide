//! Parse / `load_model` step of running Minion.

use crate::Model as ConjureModel;
use crate::ast::{
    self as conjure_ast, Atom, Expression, HasDomain, Moo, Name, OptimiseDirection, Range,
};
use crate::collections::{HashMap, HashSet, HashSetExt};
use crate::settings::{SolverFamily, select_minion_discrete_threshold};
use crate::solver::SolverError::{
    ModelFeatureNotImplemented, ModelFeatureNotSupported, ModelInvalid,
};
use crate::solver::SolverMutCallback;
use crate::solver::{SolverCallback, SolverError};
use crate::stats::SolverStats;
use itertools::Itertools as _;
use minion_ast::Model as MinionModel;
use minion_sys::ast as minion_ast;
use minion_sys::ast::{Constant, Constraint, Optimise, Var};
use minion_sys::error::MinionError;
use std::cell::Ref;
use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;
use uniplate::{Biplate, Uniplate};

/// Converts a conjure-oxide model to a `minion_sys` model.
pub fn model_to_minion(model: ConjureModel) -> Result<MinionModel, SolverError> {
    // An impossible size can leave a collection without a layout. Tightening
    // can also empty an integer domain and leave expressions over it without
    // bounds for flattening. Either case already proves infeasibility.
    if model.symbols().iter_local().any(|(_, decl)| {
        if !decl.reprs().is_empty() {
            return false;
        }
        let Some(find) = decl.as_find() else {
            return false;
        };
        use conjure_ast::GroundDomain as D;
        match find.domain_of().as_ground() {
            Some(d @ (D::Set(..) | D::MSet(..) | D::Function(..) | D::Relation(..))) => {
                d.length() == Ok(0)
            }
            Some(d) => d.is_known_empty(),
            None => false,
        }
    }) {
        let mut unsatisfiable = MinionModel::new();
        unsatisfiable.constraints.push(Constraint::False);
        return Ok(unsatisfiable);
    }
    let optimise = resolve_optimisation(&model)?;
    let mut minion_model = MinionModel::new();
    minion_model.optimise = optimise;
    let discrete_vars = collect_discrete_required_variables(&model);
    let has_optional_integer = {
        let symbols = model.symbols();
        symbols.iter_local().any(|(name, decl)| {
            !discrete_vars.contains(name)
                && decl.reprs().is_empty()
                && symbols
                    .representations_for(name)
                    .is_none_or(|reprs| reprs.is_empty())
                && decl.as_find().is_some_and(|var| {
                    matches!(
                        var.domain_of().resolve().as_deref(),
                        Ok(conjure_ast::GroundDomain::Int(_, _))
                    )
                })
        })
    };
    let threshold = if has_optional_integer {
        select_minion_discrete_threshold()
    } else {
        crate::settings::DEFAULT_MINION_DISCRETE_THRESHOLD
    };
    load_symbol_table(&model, &discrete_vars, threshold, &mut minion_model)?;
    load_constraints(&model, &mut minion_model)?;
    Ok(minion_model)
}

fn resolve_optimisation(model: &ConjureModel) -> Result<Option<Optimise>, SolverError> {
    let Some(objective) = model.objective.clone() else {
        return Ok(None);
    };

    let minimise = matches!(objective.direction, OptimiseDirection::Minimising);
    let optimise_name = match &objective.expression {
        Expression::Atomic(_, Atom::Reference(reference)) if reference.ptr.as_find().is_some() => {
            reference.name().clone()
        }
        expr => {
            return Err(ModelInvalid(format!(
                "objective expression must be a decision variable reference after normalisation, got {expr}"
            )));
        }
    };

    Ok(Some(Optimise {
        minimise,
        var: Var::NameRef(name_to_string(optimise_name)),
    }))
}

/// Loads the symbol table into `minion_model`.
fn load_symbol_table(
    conjure_model: &ConjureModel,
    discrete_vars: &HashSet<conjure_ast::Name>,
    threshold: usize,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    let mut search_vars: HashSet<conjure_ast::Name> = HashSet::new();
    let prefix;
    let order = if let Some(internal) = &conjure_model.search_order {
        Some(internal)
    } else if let Some(items) = &conjure_model.branching {
        prefix = items
            .iter()
            .map(|item| match item {
                Expression::Atomic(_, Atom::Reference(reference)) => Ok(reference.name().clone()),
                _ => Err(ModelInvalid(format!(
                    "Unlowered branching expression {item}"
                ))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Some(&prefix)
    } else {
        None
    };
    if let Some(vars) = order {
        for name in vars {
            let decl = conjure_model
                .symbols()
                .lookup(name)
                .ok_or_else(|| ModelInvalid(format!("search variable '{name}' does not exist")))?;

            // Minion has no variable for an abstract domain, so branching on a represented search
            // variable means branching on the variables that represent it.
            for leaf in representation_leaves(decl) {
                let leaf_name = leaf.name().clone();
                let var = leaf.as_find().ok_or_else(|| {
                    ModelInvalid(format!(
                        "search variable '{leaf_name}' is not a decision variable"
                    ))
                })?;

                if !search_vars.insert(leaf_name.clone()) {
                    continue;
                }
                load_var(
                    &leaf_name,
                    &var,
                    true,
                    discrete_vars,
                    threshold,
                    minion_model,
                )?;
            }
        }
    }
    // A branching annotation is a prefix. Internal search lists are exact.
    // The objective can vary between witnesses for a single primary
    // assignment. Minion normally takes just one completion of its auxiliary
    // variables. Search the objective as well to let it improve that witness.
    let objective =
        conjure_model
            .objective
            .as_ref()
            .and_then(|objective| match &objective.expression {
                Expression::Atomic(_, Atom::Reference(reference)) => Some(reference.name().clone()),
                _ => None,
            });
    for_each_unrepresented_var(conjure_model, |name, var, decl| {
        if search_vars.contains(name) {
            return Ok(());
        }
        let is_search_var = objective.as_ref() == Some(name)
            || (conjure_model.search_order.is_none()
                && !decl.is_find_auxiliary()
                && !matches!(name, conjure_ast::Name::Machine(_)));
        load_var(
            name,
            var,
            is_search_var,
            discrete_vars,
            threshold,
            minion_model,
        )
    })?;
    Ok(())
}

/// Plain alldiff can propagate bounds without allocating a matching graph.
fn use_gac_all_diff(atoms: &[Atom]) -> bool {
    !super::matching_too_large(atoms.iter().map(HasDomain::domain_of))
}

/// Collect variables for which Minion needs to remove individual domain values.
fn collect_discrete_required_variables(conjure_model: &ConjureModel) -> HashSet<conjure_ast::Name> {
    let mut vars = collect_table_variables(conjure_model);

    for expr in conjure_model
        .constraints()
        .iter()
        .flat_map(|constraint| constraint.universe())
    {
        match expr {
            Expression::GlobalCardinality(_, vars_expr, _)
            | Expression::MinionGcc(_, vars_expr, _, _)
            | Expression::MinionGccWeak(_, vars_expr, _, _)
            | Expression::AtMost(_, vars_expr, _)
            | Expression::AtLeast(_, vars_expr, _) => {
                vars.extend(references_in_expression(Moo::unwrap_or_clone(vars_expr)));
            }
            Expression::FlatAllDifferent(_, atoms) if use_gac_all_diff(&atoms) => {
                for atom in atoms {
                    if let Atom::Reference(reference) = atom {
                        vars.insert(reference.name().clone());
                    }
                }
            }
            _ => {}
        }
    }

    vars
}

fn references_in_expression(expr: Expression) -> HashSet<conjure_ast::Name> {
    Biplate::<conjure_ast::Reference>::universe_bi(&expr)
        .into_iter()
        .map(|reference| reference.name().clone())
        .collect()
}

fn collect_table_variables(conjure_model: &ConjureModel) -> HashSet<conjure_ast::Name> {
    conjure_model
        .constraints()
        .iter()
        .flat_map(|expr| expr.universe())
        .filter_map(|expr| match expr {
            conjure_ast::Expression::Table(_, tuple_expr, _)
            | conjure_ast::Expression::NegativeTable(_, tuple_expr, _) => {
                Some(Moo::unwrap_or_clone(tuple_expr))
            }
            flat @ (conjure_ast::Expression::FlatTable(..)
            | conjure_ast::Expression::FlatShortTable(..)) => Some(flat),
            _ => None,
        })
        .flat_map(|tuple_expr| Biplate::<conjure_ast::Reference>::universe_bi(&tuple_expr))
        .map(|reference| reference.name().clone())
        .collect()
}

/// The variables a search variable is really branched on.
///
/// Minion has no variable for an abstract domain, so a represented variable stands in for the
/// variables representing it -- recursively, as those can be represented in turn (a matrix of sets,
/// say). An unrepresented variable is its own only leaf.
fn representation_leaves(decl: conjure_ast::DeclarationPtr) -> Vec<conjure_ast::DeclarationPtr> {
    let repr_vars: Vec<_> = {
        let reprs = decl.reprs();
        reprs
            .iter()
            .next()
            .map(|(_, state)| state.repr_vars().into_iter().collect())
            .unwrap_or_default()
    };

    if repr_vars.is_empty() {
        return vec![decl];
    }

    repr_vars
        .into_iter()
        .flat_map(representation_leaves)
        .collect()
}

fn for_each_unrepresented_var(
    conjure_model: &ConjureModel,
    mut f: impl FnMut(
        &conjure_ast::Name,
        &conjure_ast::DecisionVariable,
        &conjure_ast::DeclarationPtr,
    ) -> Result<(), SolverError>,
) -> Result<(), SolverError> {
    let symbols = conjure_model.symbols();
    let original_find_positions: HashMap<_, _> = symbols
        .iter_local()
        .filter(|(_, decl)| decl.as_find().is_some() && decl.source().is_none())
        .enumerate()
        .map(|(position, (name, _))| (name.clone(), position))
        .collect();

    let mut variables = Vec::new();
    for (name, decl) in symbols.iter_local() {
        let Some(var) = decl.as_find() else {
            continue;
        };

        if !decl.reprs().is_empty() {
            continue;
        }

        if !symbols
            .representations_for(name)
            .is_none_or(|x| x.is_empty())
        {
            continue;
        }

        drop(var);
        variables.push((name.clone(), decl.clone()));
    }
    drop(symbols);

    // Representation variables are inserted when the rewriter first encounters a reference. That
    // traversal order need not match the order of the original `find` declarations, but Minion's
    // static variable order is highly sensitive to it. Group leaves by their ultimate source's
    // original declaration position. `sort_by_key` is stable, so the representation's own order
    // (matrix component 1, component 2, ...) is retained within each group.
    sort_by_original_find_order(&mut variables, &original_find_positions);

    for (name, decl) in variables {
        let var = decl.as_find().ok_or_else(|| {
            ModelInvalid(format!(
                "decision variable '{name}' changed kind while loading the Minion model"
            ))
        })?;
        f(&name, &var, &decl)?;
    }

    Ok(())
}

fn sort_by_original_find_order(
    variables: &mut [(conjure_ast::Name, conjure_ast::DeclarationPtr)],
    original_find_positions: &HashMap<conjure_ast::Name, usize>,
) {
    variables.sort_by_key(|(_, decl)| {
        let source_name = ultimate_source(decl).name().clone();
        original_find_positions
            .get(&source_name)
            .copied()
            .unwrap_or(usize::MAX)
    });
}

/// Follow representation-generated declarations back to the original declaration.
fn ultimate_source(decl: &conjure_ast::DeclarationPtr) -> conjure_ast::DeclarationPtr {
    let mut current = decl.clone();
    loop {
        let source = current.source().clone();
        let Some(source) = source else {
            return current;
        };
        current = source;
    }
}

/// Loads a single variable into `minion_model`
fn load_var(
    name: &conjure_ast::Name,
    var: &conjure_ast::DecisionVariable,
    search_var: bool,
    table_vars: &HashSet<conjure_ast::Name>,
    threshold: usize,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    let resolved_domain = var.domain_of().resolve();
    let force_discrete = table_vars.contains(name);
    match resolved_domain.as_deref() {
        Ok(conjure_ast::GroundDomain::Bool) => load_booldomain_var(name, search_var, minion_model),
        Ok(conjure_ast::GroundDomain::Int(ranges, _)) => load_intdomain_var(
            name,
            ranges,
            search_var,
            force_discrete,
            threshold,
            minion_model,
        ),
        x => Err(ModelFeatureNotSupported(format!(
            "variable {name} has unsupported domain {x:?}"
        ))),
    }
}

/// Loads a variable with domain IntDomain into `minion_model`
fn load_intdomain_var(
    name: &conjure_ast::Name,
    ranges: &[conjure_ast::Range<i32>],
    search_var: bool,
    force_discrete: bool,
    threshold: usize,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    let str_name = name_to_string(name.to_owned());

    // Minion requires disjoint, non-adjacent intervals. Keep the common
    // single-range case allocation-free.
    let ranges = if ranges.len() > 1 {
        &Range::normalise(ranges)
    } else {
        ranges
    };

    // Both BOUND and DISCRETE support w-inintervalset. Send two endpoints
    // per interval, even when the domain contains billions of values.
    if ranges.len() > 1 {
        let mut endpoints = Vec::with_capacity(2 * ranges.len());
        for range in ranges {
            let (Some(&lo), Some(&hi)) = (range.low(), range.high()) else {
                return Err(ModelFeatureNotSupported(format!(
                    "non-finite int domain with multiple ranges for variable {name}"
                )));
            };
            endpoints.extend([Constant::Integer(lo), Constant::Integer(hi)]);
        }
        minion_model.constraints.push(Constraint::WInIntervalSet(
            Var::NameRef(str_name.clone()),
            endpoints,
        ));
    }
    let (low, high) = if ranges.is_empty() {
        // Minion needs a variable for references to the find, even in an unsatisfiable model.
        minion_model.constraints.push(Constraint::False);
        (0, 0)
    } else {
        Range::spanning(ranges).int_bounds_with_defaults()
    };

    let size = i64::from(high) - i64::from(low) + 1;
    let use_discrete = force_discrete || size as u128 <= threshold as u128;

    let domain = if use_discrete {
        minion_ast::VarDomain::Discrete(low, high)
    } else {
        minion_ast::VarDomain::Bound(low, high)
    };

    try_add_var(str_name, domain, search_var, minion_model)
}

/// Loads a variable with domain BoolDomain into `minion_model`
fn load_booldomain_var(
    name: &conjure_ast::Name,
    search_var: bool,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    let str_name = name_to_string(name.to_owned());
    let domain = minion_ast::VarDomain::Bool;
    try_add_var(str_name, domain, search_var, minion_model)
}

fn try_add_var(
    name: minion_ast::VarName,
    domain: minion_ast::VarDomain,
    search_var: bool,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    let added = if search_var {
        minion_model.named_variables.add_var(name.clone(), domain)
    } else {
        minion_model
            .named_variables
            .add_aux_var(name.clone(), domain)
    };
    added.ok_or(ModelInvalid(format!("variable {name:?} is defined twice")))
}

fn name_to_string(name: conjure_ast::Name) -> String {
    match name {
        // print machine names in a custom, easier to regex, way.
        conjure_ast::Name::Machine(x) => format!("__conjure_machine_name_{x}"),
        // Representation names can be nested (record -> tuple -> atoms), so
        // delimiter-based encoding is ambiguous. JSON encoded as hex is fully
        // reversible and only uses characters accepted by Minion identifiers.
        name @ conjure_ast::Name::Represented(_) => {
            let json = serde_json::to_vec(&name).expect("Name serialization cannot fail");
            let encoded = json
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            format!("__conjure_represented_name_json_{encoded}")
        }
        x => format!("{x}"),
    }
}

/// Loads the constraints into `minion_model`.
fn load_constraints(
    conjure_model: &ConjureModel,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    for expr in conjure_model.constraints().iter() {
        // TODO: top level false / trues should not go to the solver to begin with
        // ... but changing this at this stage would require rewriting the tester
        use crate::ast::Metadata;
        use conjure_ast::Atom;
        use conjure_ast::Expression as Expr;
        use conjure_ast::Literal;

        match expr {
            // top level false
            Expr::Atomic(_, Atom::Literal(Literal::Bool(false))) => {
                minion_model.constraints.push(minion_ast::Constraint::False);
            }
            // top level true
            Expr::Atomic(_, Atom::Literal(Literal::Bool(true))) => {
                minion_model.constraints.push(minion_ast::Constraint::True);
            }

            _ => {
                load_expr(expr.to_owned(), minion_model)?;
            }
        }
    }
    Ok(())
}

/// Adds `expr` to `minion_model`.
fn load_expr(
    expr: conjure_ast::Expression,
    minion_model: &mut MinionModel,
) -> Result<(), SolverError> {
    load_constraint(expr, minion_model, &mut HashSet::new(), false)
}

/// Posts `expr`, following boolean value lettings as they are reached.
///
/// Rewriting lowers each letting body in place and leaves the use as a name. A root reference
/// therefore still names that letting, whose body may be an `and` Minion would not accept as an
/// atom. Inlining only while loading posts that body as constraints and does not copy it back into
/// the model.
///
/// A top-level `and` that did not come from a letting is still rejected: root normalisation is
/// supposed to have flattened it already. An `and` that is a letting body is the constraint list.
fn load_constraint(
    expr: conjure_ast::Expression,
    minion_model: &mut MinionModel,
    lettings: &mut HashSet<conjure_ast::serde::ObjId>,
    inlined: bool,
) -> Result<(), SolverError> {
    if let Some((id, name, body)) = boolean_constraint_letting(&expr) {
        if !lettings.insert(id.clone()) {
            return Err(ModelInvalid(format!(
                "cyclic value letting '{name}' in a Minion constraint"
            )));
        }
        let loaded = load_constraint(body, minion_model, lettings, true);
        lettings.remove(&id);
        return loaded;
    }

    if let conjure_ast::Expression::And(_, matrix) = expr {
        if !inlined {
            return Err(SolverError::ModelInvalid(
                "top-level and must be flattened into the root constraint list before Minion loading"
                    .to_string(),
            ));
        }
        let conjuncts = Moo::unwrap_or_clone(matrix)
            .unwrap_matrix_unchecked()
            .ok_or_else(|| {
                SolverError::ModelFeatureNotSupported(
                    "The inside of an and expression is not a matrix.".to_string(),
                )
            })?
            .0;
        for conjunct in conjuncts {
            load_constraint(conjunct, minion_model, lettings, true)?;
        }
        return Ok(());
    }

    minion_model
        .constraints
        .push(parse_expr_following_lettings(expr, lettings)?);
    Ok(())
}

/// A boolean value letting used where Minion expects a constraint.
fn boolean_constraint_letting(
    expr: &conjure_ast::Expression,
) -> Option<(conjure_ast::serde::ObjId, String, conjure_ast::Expression)> {
    let conjure_ast::Expression::Atomic(_, conjure_ast::Atom::Reference(reference)) = expr else {
        return None;
    };
    let body = reference.boolean_formula_letting_body()?;
    Some((reference.id(), reference.name().to_string(), body))
}

/// Parses a Conjure Oxide expression into a `minion_sys` constraint.
fn parse_expr(expr: conjure_ast::Expression) -> Result<minion_ast::Constraint, SolverError> {
    parse_expr_following_lettings(expr, &mut HashSet::new())
}

/// Lower a constraint to Minion, following Boolean value lettings.
fn parse_expr_following_lettings(
    expr: conjure_ast::Expression,
    lettings: &mut HashSet<conjure_ast::serde::ObjId>,
) -> Result<minion_ast::Constraint, SolverError> {
    if let Some((id, name, body)) = boolean_constraint_letting(&expr) {
        if !lettings.insert(id.clone()) {
            return Err(ModelInvalid(format!(
                "cyclic value letting '{name}' in a Minion constraint"
            )));
        }
        let parsed = parse_expr_following_lettings(body, lettings);
        lettings.remove(&id);
        return parsed;
    }

    match expr {
        conjure_ast::Expression::Atomic(_metadata, atom) => Ok(minion_ast::Constraint::WLiteral(
            parse_atom(atom)?,
            minion_ast::Constant::Integer(1),
        )),

        // The Minion adaptor currently treats bools as integers anyways, so this is a no-op
        conjure_ast::Expression::ToInt(_metadata, inner_expr) => {
            parse_expr_following_lettings(Moo::unwrap_or_clone(inner_expr), lettings)
        }

        conjure_ast::Expression::FlatAllDifferent(_metadata, atoms) => {
            let propagator = if use_gac_all_diff(&atoms) {
                Constraint::GacAllDiff
            } else {
                Constraint::AllDiff
            };
            Ok(propagator(parse_atoms(atoms)?))
        }
        conjure_ast::Expression::FlatSumLeq(_metadata, lhs, rhs) => Ok(
            minion_ast::Constraint::SumLeq(parse_atoms(lhs)?, parse_atom(rhs)?),
        ),
        conjure_ast::Expression::FlatSumGeq(_metadata, lhs, rhs) => Ok(
            minion_ast::Constraint::SumGeq(parse_atoms(lhs)?, parse_atom(rhs)?),
        ),
        conjure_ast::Expression::FlatIneq(_metadata, a, b, c) => Ok(minion_ast::Constraint::Ineq(
            parse_atom(Moo::unwrap_or_clone(a))?,
            parse_atom(Moo::unwrap_or_clone(b))?,
            parse_literal(*c)?,
        )),
        conjure_ast::Expression::Not(_metadata, inner) => {
            let inner_expr = Moo::unwrap_or_clone(inner);
            match inner_expr {
                conjure_ast::Expression::Atomic(
                    _,
                    conjure_ast::Atom::Literal(conjure_ast::Literal::Bool(v)),
                ) => Ok(if v {
                    minion_ast::Constraint::False
                } else {
                    minion_ast::Constraint::True
                }),
                conjure_ast::Expression::Atomic(_, atom) => Ok(minion_ast::Constraint::WLiteral(
                    parse_atom(atom)?,
                    minion_ast::Constant::Integer(0),
                )),
                other => {
                    if let Some(conjure_ast::Literal::Bool(v)) = conjure_ast::eval_constant(&other)
                    {
                        Ok(if v {
                            minion_ast::Constraint::False
                        } else {
                            minion_ast::Constraint::True
                        })
                    } else {
                        Err(ModelFeatureNotSupported(format!(
                            "unsupported negation form for Minion: {other}"
                        )))
                    }
                }
            }
        }
        conjure_ast::Expression::Neq(_metadata, a, b) => Ok(minion_ast::Constraint::DisEq(
            parse_atomic_expr(Moo::unwrap_or_clone(a))?,
            parse_atomic_expr(Moo::unwrap_or_clone(b))?,
        )),
        conjure_ast::Expression::FlatShortTable(_, inputs, rows) => {
            let vars = inputs
                .into_iter()
                .map(parse_atom)
                .collect::<Result<Vec<_>, _>>()?;
            for row in &rows {
                let mut positions = HashSet::new();
                if row
                    .iter()
                    .any(|(position, _)| *position >= vars.len() || !positions.insert(*position))
                {
                    return Err(ModelInvalid(
                        "FlatShortTable positions must be distinct and in range".into(),
                    ));
                }
            }
            let rows = rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|(position, value)| (position, minion_ast::Constant::Integer(value)))
                        .collect()
                })
                .collect();
            Ok(minion_ast::Constraint::ShortStr2(vars, rows))
        }
        conjure_ast::Expression::FlatTable(_, inputs, rows, negative) => {
            let kind = if negative {
                TableConstraintKind::NegativeTable
            } else {
                TableConstraintKind::Table
            };
            let vars = inputs
                .into_iter()
                .map(parse_atom)
                .collect::<Result<Vec<_>, _>>()?;
            if rows.iter().any(|row| row.len() != vars.len()) {
                return Err(ModelInvalid(
                    "FlatTable row width does not match inputs".into(),
                ));
            }
            Ok(kind.into_constraint(
                vars,
                rows.into_iter()
                    .map(|row| row.into_iter().map(minion_ast::Constant::Integer).collect())
                    .collect(),
            ))
        }
        conjure_ast::Expression::AtLeast(_, vars, bounds) => parse_occurrence_constraint(
            GlobalCardinalityConstraintKind::AtLeast,
            Moo::unwrap_or_clone(vars),
            &bounds,
        ),
        conjure_ast::Expression::AtMost(_, vars, bounds) => parse_occurrence_constraint(
            GlobalCardinalityConstraintKind::AtMost,
            Moo::unwrap_or_clone(vars),
            &bounds,
        ),
        conjure_ast::Expression::MinionGcc(_metadata, vars_expr, values_expr, counts_expr) => {
            parse_gcc_constraint(
                Moo::unwrap_or_clone(vars_expr),
                Moo::unwrap_or_clone(values_expr),
                Moo::unwrap_or_clone(counts_expr),
                false,
            )
        }
        conjure_ast::Expression::MinionGccWeak(_metadata, vars_expr, values_expr, counts_expr) => {
            parse_gcc_constraint(
                Moo::unwrap_or_clone(vars_expr),
                Moo::unwrap_or_clone(values_expr),
                Moo::unwrap_or_clone(counts_expr),
                true,
            )
        }
        conjure_ast::Expression::MinionDivEqUndefZero(_metadata, a, b, c) => {
            Ok(minion_ast::Constraint::DivUndefZero(
                (
                    parse_atom(Moo::unwrap_or_clone(a))?,
                    parse_atom(Moo::unwrap_or_clone(b))?,
                ),
                parse_atom(Moo::unwrap_or_clone(c))?,
            ))
        }
        conjure_ast::Expression::MinionModuloEqUndefZero(_metadata, a, b, c) => {
            Ok(minion_ast::Constraint::ModuloUndefZero(
                (
                    parse_atom(Moo::unwrap_or_clone(a))?,
                    parse_atom(Moo::unwrap_or_clone(b))?,
                ),
                parse_atom(Moo::unwrap_or_clone(c))?,
            ))
        }
        conjure_ast::Expression::MinionWInIntervalSet(_metadata, a, xs) => {
            Ok(minion_ast::Constraint::WInIntervalSet(
                parse_atom(a)?,
                xs.into_iter()
                    .map(minion_ast::Constant::Integer)
                    .collect_vec(),
            ))
        }
        conjure_ast::Expression::MinionWInSet(_metadata, a, xs) => {
            Ok(minion_ast::Constraint::WInset(
                parse_atom(a)?,
                xs.into_iter()
                    .map(minion_ast::Constant::Integer)
                    .collect_vec(),
            ))
        }
        conjure_ast::Expression::MinionElementOne(_, vec, i, e) => {
            Ok(minion_ast::Constraint::ElementOne(
                parse_atoms(vec)?,
                parse_atom(Moo::unwrap_or_clone(i))?,
                parse_atom(Moo::unwrap_or_clone(e))?,
            ))
        }

        conjure_ast::Expression::Or(_metadata, e) => Ok(minion_ast::Constraint::WatchedOr(
            Moo::unwrap_or_clone(e)
                .unwrap_matrix_unchecked()
                .ok_or_else(|| {
                    SolverError::ModelFeatureNotSupported(
                        "The inside of an or expression is not a matrix.".to_string(),
                    )
                })?
                .0
                .iter()
                .map(|x| parse_expr_following_lettings(x.to_owned(), lettings))
                .collect::<Result<Vec<minion_ast::Constraint>, SolverError>>()?,
        )),
        conjure_ast::Expression::And(_metadata, e) => Ok(minion_ast::Constraint::WatchedAnd(
            Moo::unwrap_or_clone(e)
                .unwrap_matrix_unchecked()
                .ok_or_else(|| {
                    SolverError::ModelFeatureNotSupported(
                        "The inside of an and expression is not a matrix.".to_string(),
                    )
                })?
                .0
                .iter()
                .map(|x| parse_expr_following_lettings(x.to_owned(), lettings))
                .collect::<Result<Vec<minion_ast::Constraint>, SolverError>>()?,
        )),
        conjure_ast::Expression::Eq(_metadata, a, b) => Ok(minion_ast::Constraint::Eq(
            parse_atomic_expr(Moo::unwrap_or_clone(a))?,
            parse_atomic_expr(Moo::unwrap_or_clone(b))?,
        )),

        conjure_ast::Expression::FlatWatchedLiteral(_metadata, reference, k) => {
            // `not` of a boolean reference becomes a watched literal before loading. A boolean
            // value letting has a bool domain, so that rule treats the letting name as a variable
            // and would ask Minion for a name that was never declared.
            if let Some(body) = reference.boolean_formula_letting_body() {
                let id = reference.id();
                let name = reference.name().to_string();
                if !lettings.insert(id.clone()) {
                    return Err(ModelInvalid(format!(
                        "cyclic value letting '{name}' in a Minion constraint"
                    )));
                }
                let forced_true = match k {
                    conjure_ast::Literal::Bool(value) => value,
                    conjure_ast::Literal::Int(value) => value != 0,
                    _ => {
                        lettings.remove(&id);
                        return Err(ModelInvalid(format!(
                            "watched literal on value letting '{name}' has value {k}"
                        )));
                    }
                };
                let parsed = if forced_true {
                    parse_expr_following_lettings(body, lettings)
                } else {
                    // `not(X) ~> reify(X, 0)`, the same encoding as `not_constraint_to_reify`.
                    parse_expr_following_lettings(
                        Expression::MinionReify(
                            conjure_ast::Metadata::new(),
                            Moo::new(body),
                            Atom::Literal(conjure_ast::Literal::Bool(false)),
                        ),
                        lettings,
                    )
                };
                lettings.remove(&id);
                return parsed;
            }
            Ok(minion_ast::Constraint::WLiteral(
                parse_reference_atom(reference)?,
                parse_literal(k)?,
            ))
        }
        conjure_ast::Expression::MinionReify(_metadata, e, v) => Ok(minion_ast::Constraint::Reify(
            Box::new(parse_expr_following_lettings(
                Moo::unwrap_or_clone(e),
                lettings,
            )?),
            parse_atom(v)?,
        )),

        conjure_ast::Expression::MinionReifyImply(_metadata, e, v) => {
            Ok(minion_ast::Constraint::ReifyImply(
                Box::new(parse_expr_following_lettings(
                    Moo::unwrap_or_clone(e),
                    lettings,
                )?),
                parse_atom(v)?,
            ))
        }

        conjure_ast::Expression::AuxDeclaration(_metadata, reference, expr) => {
            Ok(minion_ast::Constraint::Eq(
                parse_name(reference.ptr().name().clone())?,
                parse_atomic_expr(Moo::unwrap_or_clone(expr))?,
            ))
        }

        conjure_ast::Expression::FlatMinusEq(_metadata, a, b) => {
            Ok(minion_ast::Constraint::MinusEq(
                parse_atom(Moo::unwrap_or_clone(a))?,
                parse_atom(Moo::unwrap_or_clone(b))?,
            ))
        }

        conjure_ast::Expression::FlatProductEq(_metadata, a, b, c) => {
            Ok(minion_ast::Constraint::Product(
                (
                    parse_atom(Moo::unwrap_or_clone(a))?,
                    parse_atom(Moo::unwrap_or_clone(b))?,
                ),
                parse_atom(Moo::unwrap_or_clone(c))?,
            ))
        }
        conjure_ast::Expression::FlatWeightedSumLeq(_, terms, total) => {
            let (coefficients, vars) = parse_weighted_terms(terms)?;
            Ok(Constraint::WeightedSumLeq(
                coefficients,
                vars,
                parse_atom(Moo::unwrap_or_clone(total))?,
            ))
        }
        conjure_ast::Expression::FlatWeightedSumGeq(_, terms, total) => {
            let (coefficients, vars) = parse_weighted_terms(terms)?;
            Ok(Constraint::WeightedSumGeq(
                coefficients,
                vars,
                parse_atom(Moo::unwrap_or_clone(total))?,
            ))
        }
        conjure_ast::Expression::FlatAbsEq(_metadata, x, y) => Ok(minion_ast::Constraint::Abs(
            parse_atom(Moo::unwrap_or_clone(x))?,
            parse_atom(Moo::unwrap_or_clone(y))?,
        )),
        conjure_ast::Expression::FlatMinEq(_metadata, vars, result) => Ok(
            minion_ast::Constraint::Min(parse_atoms(vars)?, parse_atom(result)?),
        ),
        conjure_ast::Expression::MinionPow(_, x, y, z) => Ok(minion_ast::Constraint::Pow(
            (
                parse_atom(Moo::unwrap_or_clone(x))?,
                parse_atom(Moo::unwrap_or_clone(y))?,
            ),
            parse_atom(Moo::unwrap_or_clone(z))?,
        )),
        conjure_ast::Expression::FlatLexLt(_metadata, lhs, rhs) => Ok(
            minion_ast::Constraint::LexLess(parse_atoms(lhs)?, parse_atoms(rhs)?),
        ),
        conjure_ast::Expression::FlatLexLeq(_metadata, lhs, rhs) => Ok(
            minion_ast::Constraint::LexLeq(parse_atoms(lhs)?, parse_atoms(rhs)?),
        ),
        expr => Err(ModelFeatureNotSupported(format!(
            "unsupported Minion constraint: {expr}"
        ))),
    }
}

#[derive(Clone, Copy)]
enum TableConstraintKind {
    Table,
    NegativeTable,
}

impl TableConstraintKind {
    fn into_constraint(
        self,
        vars: Vec<minion_ast::Var>,
        tuples: Vec<Vec<minion_ast::Constant>>,
    ) -> minion_ast::Constraint {
        match self {
            Self::Table => minion_ast::Constraint::Table(vars, tuples),
            Self::NegativeTable => minion_ast::Constraint::NegativeTable(vars, tuples),
        }
    }
}

#[derive(Clone, Copy)]
enum GlobalCardinalityConstraintKind {
    AtLeast,
    AtMost,
}

impl GlobalCardinalityConstraintKind {
    fn name(self) -> &'static str {
        match self {
            Self::AtLeast => "atLeast",
            Self::AtMost => "atMost",
        }
    }

    /// Post one native bound per pair.
    fn into_constraint(
        self,
        vars: Vec<minion_ast::Var>,
        value: minion_ast::Constant,
        count: minion_ast::Constant,
    ) -> minion_ast::Constraint {
        match self {
            Self::AtLeast => minion_ast::Constraint::OccurrenceGeq(vars, value, count),
            Self::AtMost => minion_ast::Constraint::OccurrenceLeq(vars, value, count),
        }
    }
}

/// Lower the constant bounds left after decision-valued bounds have been rewritten.
fn parse_occurrence_constraint(
    kind: GlobalCardinalityConstraintKind,
    vars_expr: conjure_ast::Expression,
    bounds: &conjure_ast::Expression,
) -> Result<minion_ast::Constraint, SolverError> {
    let vars = parse_expr_matrix_vars(vars_expr, kind.name(), "vars")?;
    let pairs = conjure_ast::eval::function_mappings(bounds).ok_or_else(|| {
        ModelInvalid(format!(
            "{} expects a function of occurrence bounds",
            kind.name()
        ))
    })?;
    let constant = |entry: &conjure_ast::Expression| {
        conjure_ast::eval_constant(entry)
            .ok_or_else(|| {
                ModelInvalid(format!(
                    "{} requires constant occurrence bounds in Minion",
                    kind.name()
                ))
            })
            .and_then(parse_literal)
    };
    let constraints = pairs
        .into_iter()
        .map(|(value, count)| {
            Ok(kind.into_constraint(vars.clone(), constant(&value)?, constant(&count)?))
        })
        .collect::<Result<Vec<_>, SolverError>>()?;

    match constraints.as_slice() {
        [] => Ok(minion_ast::Constraint::True),
        [constraint] => Ok(constraint.clone()),
        _ => Ok(minion_ast::Constraint::WatchedAnd(constraints)),
    }
}

fn parse_gcc_constraint(
    vars_expr: conjure_ast::Expression,
    values_expr: conjure_ast::Expression,
    counts_expr: conjure_ast::Expression,
    weak: bool,
) -> Result<minion_ast::Constraint, SolverError> {
    let vars = parse_expr_matrix_vars(vars_expr, "gcc", "vars")?;
    let values = parse_expr_matrix_constants(values_expr, "gcc", "values")?;
    let counts = parse_expr_matrix_vars(counts_expr, "gcc", "counts")?;

    if values.len() != counts.len() {
        return Err(ModelInvalid(
            "gcc values length does not match counts length".to_string(),
        ));
    }

    Ok(if weak {
        minion_ast::Constraint::GccWeak(vars, values, counts)
    } else {
        minion_ast::Constraint::Gcc(vars, values, counts)
    })
}

fn parse_expr_matrix_vars(
    expr: conjure_ast::Expression,
    constraint_name: &str,
    argument_name: &str,
) -> Result<Vec<minion_ast::Var>, SolverError> {
    let (elems, _) = materialise_matrix_unchecked(expr, constraint_name, argument_name)?;

    elems.into_iter().map(parse_atomic_expr).collect()
}

fn parse_expr_matrix_constants(
    expr: conjure_ast::Expression,
    constraint_name: &str,
    argument_name: &str,
) -> Result<Vec<minion_ast::Constant>, SolverError> {
    let (elems, _) = materialise_matrix_unchecked(expr, constraint_name, argument_name)?;

    elems
        .into_iter()
        .map(|elem| {
            conjure_ast::eval_constant(&elem)
                .ok_or_else(|| {
                    ModelInvalid(format!(
                        "{constraint_name} {argument_name} argument contains a non-constant expression"
                    ))
                })
                .and_then(parse_literal)
        })
        .collect()
}

/// Resolve matrix aliases through the shared matrix accessor.
fn materialise_matrix_unchecked(
    expr: conjure_ast::Expression,
    constraint_name: &str,
    argument_name: &str,
) -> Result<(Vec<conjure_ast::Expression>, conjure_ast::DomainPtr), SolverError> {
    expr.unwrap_matrix_unchecked().ok_or_else(|| {
        ModelInvalid(format!(
            "{constraint_name} {argument_name} argument is not a matrix"
        ))
    })
}

/// Convert a variable, literal or constant expression to a Minion argument.
fn parse_atomic_expr(expr: conjure_ast::Expression) -> Result<minion_ast::Var, SolverError> {
    match expr {
        // Minion treats bools as ints anyways, so this is a no-op at this stage
        conjure_ast::Expression::ToInt(_metadata, inner_expr) => {
            parse_atomic_expr(Moo::unwrap_or_clone(inner_expr))
        }
        conjure_ast::Expression::Atomic(_, atom) => parse_atom(atom),
        expr => {
            if let Some(lit) = conjure_ast::eval_constant(&expr) {
                return Ok(minion_ast::Var::ConstantAsVar(parse_literal_as_int(lit)?));
            }

            Err(ModelInvalid(format!(
                "expected atomic expression, got {expr}"
            )))
        }
    }
}

fn parse_atoms(exprs: Vec<conjure_ast::Atom>) -> Result<Vec<minion_ast::Var>, SolverError> {
    exprs.into_iter().map(parse_atom).collect()
}

fn parse_atom(atom: conjure_ast::Atom) -> Result<minion_ast::Var, SolverError> {
    match atom {
        conjure_ast::Atom::Literal(l) => {
            Ok(minion_ast::Var::ConstantAsVar(parse_literal_as_int(l)?))
        }
        conjure_ast::Atom::Reference(reference) => parse_reference_atom(reference),

        x => Err(ModelFeatureNotSupported(format!(
            "expected a literal or a reference but got `{x}`"
        ))),
    }
}

fn parse_reference_atom(reference: conjure_ast::Reference) -> Result<minion_ast::Var, SolverError> {
    if let Some(lit) = reference.resolve_constant() {
        return Ok(minion_ast::Var::ConstantAsVar(parse_literal_as_int(lit)?));
    }

    if let Some(inner_atom) = reference.resolve_atomic() {
        return parse_atom(inner_atom);
    }

    let decl_kind = reference.ptr().kind();
    match decl_kind.deref() {
        conjure_ast::DeclarationKind::ValueLetting(expr, _) => {
            Err(ModelFeatureNotSupported(format!(
                "value letting '{}' did not resolve to an atomic expression: {expr}",
                reference.name()
            )))
        }
        conjure_ast::DeclarationKind::DomainLetting(_) => Err(ModelFeatureNotSupported(format!(
            "domain reference used where atom expected: {}",
            reference.name()
        ))),
        _ => parse_name(reference.name().clone()),
    }
}

fn parse_literal_as_int(k: conjure_ast::Literal) -> Result<i32, SolverError> {
    match k {
        conjure_ast::Literal::Int(n) => Ok(n),
        conjure_ast::Literal::Bool(true) => Ok(1),
        conjure_ast::Literal::Bool(false) => Ok(0),
        x => Err(ModelInvalid(format!("expected a literal but got `{x:?}`"))),
    }
}

/// Minion takes the coefficients and variables in separate lists.
fn parse_weighted_terms(
    terms: Vec<conjure_ast::WeightedTerm>,
) -> Result<(Vec<Constant>, Vec<Var>), SolverError> {
    terms
        .into_iter()
        .map(|term| Ok((Constant::Integer(term.coefficient), parse_atom(term.atom)?)))
        .collect()
}

fn parse_literal(k: conjure_ast::Literal) -> Result<minion_ast::Constant, SolverError> {
    Ok(minion_ast::Constant::Integer(parse_literal_as_int(k)?))
}

fn parse_name(name: conjure_ast::Name) -> Result<minion_ast::Var, SolverError> {
    Ok(minion_ast::Var::NameRef(name_to_string(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{DeclarationPtr, Domain, Literal, Metadata};

    #[test]
    fn unsupported_argument_is_printed_as_an_expression() {
        let x = DeclarationPtr::new_find(
            Name::user("x"),
            Domain::int(vec![crate::ast::Range::Bounded(1, 2)]),
        );
        let image = Expression::Image(
            Metadata::new(),
            Moo::new(Expression::from(Literal::AbstractLiteral(
                crate::ast::AbstractLiteral::Function(vec![]),
            ))),
            Moo::new(Expression::from(crate::ast::Reference::new(x))),
        );
        let expr = Expression::CatchUndefined(
            Metadata::new(),
            Moo::new(image),
            Moo::new(Expression::from(9)),
        );
        let error = parse_atomic_expr(expr).unwrap_err();
        assert!(matches!(
            error,
            SolverError::ModelInvalid(message)
                if message == "expected atomic expression, got catchUndefined(image(function(),x), 9)"
        ));
    }

    #[test]
    fn flat_alldiff_uses_gac_propagation() {
        let constraint = parse_expr(Expression::FlatAllDifferent(
            Metadata::new(),
            vec![
                Atom::Literal(Literal::Int(1)),
                Atom::Literal(Literal::Int(2)),
            ],
        ))
        .unwrap();

        assert!(matches!(constraint, minion_ast::Constraint::GacAllDiff(_)));
    }

    #[test]
    fn top_level_and_is_rejected() {
        let true_expr = Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Bool(true)));
        let expr = Expression::And(
            Metadata::new(),
            Moo::new(crate::into_matrix_expr!(vec![true_expr.clone(), true_expr])),
        );
        let mut model = MinionModel::new();

        let err = load_expr(expr, &mut model).unwrap_err();
        assert!(matches!(err, SolverError::ModelInvalid(_)));
        assert!(model.constraints.is_empty());
    }

    #[test]
    fn boolean_value_letting_constraint_is_inlined_for_minion() {
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::bool());
        let inner = DeclarationPtr::new_value_letting(
            Name::user("inner"),
            Expression::Not(
                Metadata::new(),
                Moo::new(Expression::Atomic(
                    Metadata::new(),
                    Atom::Reference(crate::ast::Reference::new(x)),
                )),
            ),
        );
        let outer = DeclarationPtr::new_value_letting(
            Name::user("outer"),
            Expression::And(
                Metadata::new(),
                Moo::new(crate::into_matrix_expr!(vec![Expression::Atomic(
                    Metadata::new(),
                    Atom::Reference(crate::ast::Reference::new(inner)),
                )])),
            ),
        );
        let expr = Expression::Atomic(
            Metadata::new(),
            Atom::Reference(crate::ast::Reference::new(outer)),
        );
        let mut model = MinionModel::new();

        load_expr(expr, &mut model).unwrap();

        assert_eq!(model.constraints.len(), 1);
        assert!(matches!(
            &model.constraints[0],
            minion_ast::Constraint::WLiteral(_, minion_ast::Constant::Integer(0))
        ));
    }

    #[test]
    fn boolean_value_letting_alias_is_inlined_for_minion() {
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::bool());
        let inner = DeclarationPtr::new_value_letting(
            Name::user("inner"),
            Expression::Not(
                Metadata::new(),
                Moo::new(Expression::Atomic(
                    Metadata::new(),
                    Atom::Reference(crate::ast::Reference::new(x)),
                )),
            ),
        );
        let alias = DeclarationPtr::new_value_letting(
            Name::user("alias"),
            Expression::Atomic(
                Metadata::new(),
                Atom::Reference(crate::ast::Reference::new(inner)),
            ),
        );
        let expr = Expression::Atomic(
            Metadata::new(),
            Atom::Reference(crate::ast::Reference::new(alias)),
        );
        let mut model = MinionModel::new();

        load_expr(expr, &mut model).unwrap();

        assert_eq!(model.constraints.len(), 1);
        assert!(matches!(
            &model.constraints[0],
            minion_ast::Constraint::WLiteral(_, minion_ast::Constant::Integer(0))
        ));
    }

    #[test]
    fn negated_boolean_value_letting_is_reified_false() {
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::bool());
        let inner = DeclarationPtr::new_value_letting(
            Name::user("inner"),
            Expression::Not(
                Metadata::new(),
                Moo::new(Expression::Atomic(
                    Metadata::new(),
                    Atom::Reference(crate::ast::Reference::new(x)),
                )),
            ),
        );
        let expr = Expression::FlatWatchedLiteral(
            Metadata::new(),
            crate::ast::Reference::new(inner),
            Literal::Bool(false),
        );

        let constraint = parse_expr(expr).unwrap();

        assert!(matches!(
            constraint,
            minion_ast::Constraint::Reify(ref inner, minion_ast::Var::ConstantAsVar(0))
                if matches!(
                    inner.as_ref(),
                    minion_ast::Constraint::WLiteral(_, minion_ast::Constant::Integer(0))
                )
        ));
    }

    #[test]
    fn ultimate_source_follows_nested_representations() {
        let domain = Domain::int(vec![Range::Bounded(0, 1)]);
        let original = DeclarationPtr::new_find(Name::user("original"), domain.clone());
        let mut component = DeclarationPtr::new_find(Name::user("component"), domain.clone());
        *component.source_mut() = Some(original.clone());
        let mut encoded = DeclarationPtr::new_find(Name::user("encoded"), domain);
        *encoded.source_mut() = Some(component);

        assert_eq!(ultimate_source(&encoded), original);
    }

    #[test]
    fn represented_variables_follow_original_find_order() {
        let domain = Domain::int(vec![Range::Bounded(0, 1)]);
        let first = DeclarationPtr::new_find(Name::user("first"), domain.clone());
        let second = DeclarationPtr::new_find(Name::user("second"), domain.clone());
        let mut first_component =
            DeclarationPtr::new_find(Name::user("first_component"), domain.clone());
        *first_component.source_mut() = Some(first.clone());
        let mut second_component = DeclarationPtr::new_find(Name::user("second_component"), domain);
        *second_component.source_mut() = Some(second.clone());
        let first_component_name = first_component.name().clone();
        let second_component_name = second_component.name().clone();

        // Simulate the rewriter encountering the second variable first.
        let mut variables = vec![
            (second_component_name, second_component),
            (first_component_name, first_component),
        ];
        let positions = HashMap::from_iter([(first.name().clone(), 0), (second.name().clone(), 1)]);

        sort_by_original_find_order(&mut variables, &positions);

        assert_eq!(variables[0].0, Name::user("first_component"));
        assert_eq!(variables[1].0, Name::user("second_component"));
    }
}
