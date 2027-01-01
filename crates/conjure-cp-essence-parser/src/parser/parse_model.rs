use std::path::Path;
use std::sync::{Arc, RwLock};
use std::{fs, vec};

use super::members::Members;
use conjure_cp_core::Model;
use conjure_cp_core::ast::assertions::debug_assert_model_well_formed;
use conjure_cp_core::context::Context;
#[allow(unused)]
use uniplate::Uniplate;

use super::ParseContext;
use super::dominance::parse_dominance_relation;
use super::find::{parse_find_statement, parse_given_statement};
use super::letting::parse_letting_statement;
use super::objective::parse_objective_statement;
use super::util::{TypecheckingContext, get_tree};
use crate::diagnostics::source_map::SourceMap;
use crate::errors::{FatalParseError, ParseErrorCollection, RecoverableParseError};
use crate::expression::parse_expression;
use crate::syntax_errors::detect_syntactic_errors;
use tree_sitter::Tree;

/// A parameter file can name the problem's enum members and variant
/// constructors without gaining access to its decisions.
struct InitialScope {
    model: Model,
    members: Members,
    sites: super::sites::Sites,
}

impl InitialScope {
    fn new(context: Arc<RwLock<Context<'static>>>) -> Self {
        Self {
            model: Model::new(context),
            members: Members::default(),
            sites: Default::default(),
        }
    }
}

/// Parse an Essence file into a Model using the tree-sitter parser.
pub fn parse_essence_file_native(
    path: &str,
    context: Arc<RwLock<Context<'static>>>,
) -> Result<Model, Box<ParseErrorCollection>> {
    parse_file_into_model(Path::new(path), InitialScope::new(context))
}

/// Parse source with an optional file location for imports and diagnostics.
pub fn parse_essence_source_at(
    source: &str,
    path: Option<&Path>,
    context: Arc<RwLock<Context<'static>>>,
) -> Result<Model, Box<ParseErrorCollection>> {
    parse_source_into_model(source, path, InitialScope::new(context))
}

/// Parse a parameter file with the problem's enum members and variant constructors.
pub fn parse_parameter_file(
    path: impl AsRef<Path>,
    problem: &Model,
) -> Result<Model, Box<ParseErrorCollection>> {
    parse_file_into_model(path.as_ref(), parameter_scope(problem))
}

/// Parse parameter bindings in memory with the same scope as a parameter file.
pub fn parse_parameters(source: &str, problem: &Model) -> Result<Model, Box<ParseErrorCollection>> {
    parse_source_into_model(source, None, parameter_scope(problem))
}

fn parameter_scope(problem: &Model) -> InitialScope {
    let mut scope = InitialScope::new(problem.context.clone());
    let owner = Some(problem.symbols_ptr_unchecked().clone());
    scope.members = Members::from_symbols(owner.clone());
    let symbols = problem.symbols();
    for (_, decl) in symbols.iter_local() {
        if let Some(ty) = decl.as_enumerated_type()
            && !ty.is_empty()
        {
            scope.model.symbols_mut().insert(decl.clone());
            for member in &ty.variants {
                if let Some(binding) = symbols.lookup_local(member) {
                    scope.model.symbols_mut().insert(binding);
                }
            }
        }
    }
    if let Some(locations) = &symbols.declaration_locations {
        let inherited = scope.model.symbols();
        for (name, location) in locations.iter() {
            if inherited.lookup_local(name).is_some() || scope.members.contains_local(name, &owner)
            {
                scope.sites.inherit(name, location);
            }
        }
    }
    scope
}

/// Read a file into an initialised parser scope.
fn parse_file_into_model(
    path: &Path,
    initial: InitialScope,
) -> Result<Model, Box<ParseErrorCollection>> {
    let source_code = fs::read_to_string(path).map_err(|source| {
        Box::new(ParseErrorCollection::fatal(FatalParseError::FileRead {
            path: path.display().to_string(),
            source,
        }))
    })?;

    parse_source_into_model(&source_code, Some(path), initial)
}

/// Preserve the source and filename when reporting a parser diagnostic.
fn parse_source_into_model(
    source: &str,
    path: Option<&Path>,
    initial: InitialScope,
) -> Result<Model, Box<ParseErrorCollection>> {
    let mut errors = vec![];
    let model = parse_into_model(source, initial, &mut errors, None, path).map(|(model, _)| model);

    match model {
        Ok(Some(m)) => {
            debug_assert_model_well_formed(&m, "tree-sitter");
            Ok(m)
        }
        Ok(None) => {
            // Recoverable errors were found, return them as a ParseErrorCollection
            Err(Box::new(ParseErrorCollection::multiple(
                errors,
                Some(source.to_owned()),
                path.map(|p| p.display().to_string()),
            )))
        }
        Err(fatal) => {
            // Fatal error - wrap in ParseErrorCollection::Fatal
            Err(Box::new(ParseErrorCollection::fatal(fatal)))
        }
    }
}

pub fn parse_essence_with_context(
    src: &str,
    context: Arc<RwLock<Context<'static>>>,
    errors: &mut Vec<RecoverableParseError>,
) -> Result<Option<Model>, FatalParseError> {
    match parse_essence_with_context_and_map(src, context, errors, None)? {
        (Some(model), _source_map) => Ok(Some(model)),
        (None, _source_map) => Ok(None),
    }
}

/// Parse a model and its source map, reusing the LSP syntax tree if available.
pub fn parse_essence_with_context_and_map(
    src: &str,
    context: Arc<RwLock<Context<'static>>>,
    errors: &mut Vec<RecoverableParseError>,
    tree: Option<&Tree>,
) -> Result<(Option<Model>, SourceMap), FatalParseError> {
    parse_into_model(src, InitialScope::new(context), errors, tree, None)
}

/// Parse into the supplied scope, optionally reusing an existing syntax tree.
fn parse_into_model(
    src: &str,
    initial: InitialScope,
    errors: &mut Vec<RecoverableParseError>,
    tree: Option<&Tree>,
    path: Option<&Path>,
) -> Result<(Option<Model>, SourceMap), FatalParseError> {
    let (tree, source_code) = if let Some(tree) = tree {
        (tree.clone(), src.to_string())
    } else {
        match get_tree(src) {
            Some(tree) => tree,
            None => {
                return Err(FatalParseError::TreeSitterError(
                    "Failed to parse source code".to_string(),
                ));
            }
        }
    };

    let has_syntax_errors = tree.root_node().has_error();
    if has_syntax_errors {
        detect_syntactic_errors(src, &tree, errors);
        if tree.root_node().is_error() {
            // There is no program node whose children are statements.
            return Ok((None, SourceMap::default()));
        }
    }

    // don't detect semantic errors if there are syntactic errors, but still parse for source map.
    let mut suppressed_semantic_errors = Vec::new();
    let semantic_errors: &mut Vec<RecoverableParseError> = if has_syntax_errors {
        &mut suppressed_semantic_errors
    } else {
        errors
    };

    let mut source_map = SourceMap::default();
    let root_node = tree.root_node();

    let mut model = initial.model;
    let mut ctx = ParseContext::new(
        &source_code,
        &root_node,
        Some(model.symbols_ptr_unchecked().clone()),
        semantic_errors,
        &mut source_map,
    );

    ctx.members = initial.members;
    ctx.modules = super::modules::Scope::root(src, &tree, path);
    if model.context.read().unwrap().warn_shadows && !has_syntax_errors {
        ctx.sites = initial.sites;
        ctx.sites.enable_warnings(path);
    }
    statements(&mut ctx, root_node, &mut model)?;
    ctx.sites.finish(&mut model);
    if !errors.is_empty() {
        return Ok((None, source_map));
    }
    Ok((Some(model), source_map))
}

pub(super) fn statements<'a>(
    ctx: &mut ParseContext<'a>,
    root_node: tree_sitter::Node<'a>,
    model: &mut Model,
) -> Result<(), FatalParseError> {
    let mut cursor = root_node.walk();
    for statement in root_node.children(&mut cursor) {
        if !statement.is_named() || statement.is_error() || statement.kind() == "ERROR" {
            continue;
        }

        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        match statement.kind() {
            "single_line_comment" => {}
            "language_declaration" => {}
            "find_statement" => parse_find_statement(ctx, statement, model)?,
            "given_statement" if ctx.modules.nested => {
                super::modules::given(ctx, statement, model)?
            }
            "given_statement" => parse_given_statement(ctx, statement, model)?,
            "import_statement" => super::modules::import(ctx, statement)?,
            "choice_statement" => super::modules::choice(ctx, statement, model)?,
            "dominance_relation" if ctx.modules.nested => {
                ctx.record_error(RecoverableParseError::new(
                    "Dominance relations are not supported in modules".into(),
                    Some(statement.range()),
                ));
            }
            // `arithmetic_expr` is not a valid constraint, but the grammar accepts it here so
            // that the type checker can report "expected bool, got int" against the expression
            // itself rather than the parser rejecting the whole line as malformed.
            "bool_expr" | "atom" | "comparison_expr" | "arithmetic_expr" => {
                ctx.typechecking_context = TypecheckingContext::Boolean;
                let Some(expr) = parse_expression(ctx, statement)? else {
                    continue;
                };
                model.add_constraint(expr);
            }
            "where_statement" => {
                ctx.typechecking_context = TypecheckingContext::Boolean;
                let mut cursor = statement.walk();
                for condition in statement.named_children(&mut cursor) {
                    let Some(expr) = parse_expression(ctx, condition)? else {
                        continue;
                    };
                    if let Err(error) = conjure_cp_core::instantiate::check_where_category(&expr) {
                        ctx.record_error(RecoverableParseError::new(
                            error.to_string(),
                            Some(condition.range()),
                        ));
                    }
                    model.add_instantiation_condition(expr);
                }
            }
            "language_label" => {}
            "letting_statement" => {
                parse_letting_statement(ctx, statement)?;
            }
            "dominance_relation" => {
                let Some(dominance) = parse_dominance_relation(ctx, &statement)? else {
                    continue;
                };
                if model.dominance.is_some() {
                    ctx.record_error(RecoverableParseError::new(
                        "Duplicate dominance relation".to_string(),
                        None,
                    ));
                    continue;
                }
                model.dominance = Some(dominance);
            }
            "branching_statement" => {
                if model.branching.is_some() {
                    ctx.record_error(RecoverableParseError::new(
                        "Duplicate branching statement".to_string(),
                        Some(statement.range()),
                    ));
                    continue;
                }
                use conjure_cp_core::ast::categories::{Category, CategoryOf};
                let mut order = Vec::new();
                let mut keys = Vec::new();
                for node in super::util::named_children(&statement) {
                    if node.kind() == "single_line_comment" {
                        continue;
                    }
                    ctx.typechecking_context = TypecheckingContext::Unknown;
                    let Some(item) = parse_expression(ctx, node)? else {
                        continue;
                    };
                    if item.category_of() != Category::Decision || item.uses_auxiliary() {
                        ctx.record_error(RecoverableParseError::new(
                            format!("Expected a decision expression without findAux in branching on, got {item}"),
                            Some(node.range()),
                        ));
                        continue;
                    }
                    // Compare the keys through aliases, but keep the spelling for pretty-printing.
                    let Some(key) = item.with_value_lettings(Clone::clone) else {
                        ctx.record_error(RecoverableParseError::new(
                            format!("Cyclic branching expression {item}"),
                            Some(node.range()),
                        ));
                        continue;
                    };
                    if keys.contains(&key) {
                        ctx.record_error(RecoverableParseError::new(
                            format!("Duplicate branching expression {item}"),
                            Some(node.range()),
                        ));
                    } else {
                        keys.push(key);
                        order.push(item);
                    }
                }
                model.branching = Some(order);
            }
            "objective_statement" => {
                let Some(objective) = parse_objective_statement(ctx, &statement)? else {
                    continue;
                };
                if model.objective.is_some() {
                    ctx.record_error(RecoverableParseError::new(
                        "Duplicate objective statement".to_string(),
                        None,
                    ));
                    continue;
                }
                model.objective = Some(objective);
            }
            _ => {
                ctx.record_error(RecoverableParseError::new(
                    format!("Unexpected top-level statement: {}", statement.kind()),
                    Some(statement.range()),
                ));
                continue;
            }
        }
    }

    for condition in ctx.modules.take_checks() {
        model.add_module_condition(condition);
    }
    Ok(())
}

pub fn parse_essence(src: &str) -> Result<(Model, SourceMap), Box<ParseErrorCollection>> {
    let context = Arc::new(RwLock::new(Context::default()));
    let mut errors = vec![];
    match parse_essence_with_context_and_map(src, context, &mut errors, None) {
        Ok((Some(model), source_map)) => {
            debug_assert_model_well_formed(&model, "tree-sitter");
            Ok((model, source_map))
        }
        Ok((None, _source_map)) => {
            // Recoverable errors were found, return them as a ParseErrorCollection
            Err(Box::new(ParseErrorCollection::multiple(
                errors,
                Some(src.to_string()),
                None,
            )))
        }
        Err(fatal) => Err(Box::new(ParseErrorCollection::fatal(fatal))),
    }
}

mod test {
    #[allow(unused_imports)]
    use crate::parse_essence;
    #[allow(unused_imports)]
    use conjure_cp_core::ast::{
        Atom, DeclarationKind, Expression, Metadata, Moo, Name, ReturnType, Typeable,
    };
    #[allow(unused_imports)]
    use conjure_cp_core::{domain_int, matrix_expr, range};
    #[allow(unused_imports)]
    use std::ops::Deref;

    #[test]
    pub fn test_parse_xyz() {
        let src = "
        find x, y, z : int(1..4)
        such that x + y + z = 4
        such that x >= y
        ";

        let (model, _source_map) = parse_essence(src).unwrap();

        let st = model.symbols();
        let x = st.lookup(&Name::user("x")).unwrap();
        let y = st.lookup(&Name::user("y")).unwrap();
        let z = st.lookup(&Name::user("z")).unwrap();
        assert_eq!(x.domain(), Some(domain_int!(1..4)));
        assert_eq!(y.domain(), Some(domain_int!(1..4)));
        assert_eq!(z.domain(), Some(domain_int!(1..4)));

        let constraints = model.constraints();
        assert_eq!(constraints.len(), 2);

        let c1 = constraints[0].clone();
        let x_e = Expression::Atomic(Metadata::new(), Atom::new_ref(x));
        let y_e = Expression::Atomic(Metadata::new(), Atom::new_ref(y));
        let z_e = Expression::Atomic(Metadata::new(), Atom::new_ref(z));
        assert_eq!(
            c1,
            Expression::Eq(
                Metadata::new(),
                Moo::new(Expression::Sum(
                    Metadata::new(),
                    Moo::new(matrix_expr!(
                        Expression::Sum(
                            Metadata::new(),
                            Moo::new(matrix_expr!(x_e.clone(), y_e.clone()))
                        ),
                        z_e
                    ))
                )),
                Moo::new(Expression::Atomic(Metadata::new(), 4.into()))
            )
        );

        let c2 = constraints[1].clone();
        assert_eq!(
            c2,
            Expression::Geq(Metadata::new(), Moo::new(x_e), Moo::new(y_e))
        );
    }

    #[test]
    pub fn test_parse_bare_int_domain_is_unbounded() {
        let src = "given a : int";
        let (model, _source_map) = parse_essence(src).unwrap();

        let st = model.symbols();
        let a = st.lookup(&Name::user("a")).unwrap();
        assert_eq!(
            a.domain(),
            Some(conjure_cp_core::ast::Domain::int_ground(vec![
                conjure_cp_core::ast::Range::Unbounded
            ]))
        );
    }

    #[test]
    pub fn test_parse_empty_int_domain() {
        let src = "find x : int()";
        let (model, _source_map) = parse_essence(src).unwrap();

        let st = model.symbols();
        let x = st.lookup(&Name::user("x")).unwrap();
        assert_eq!(x.domain(), Some(domain_int!()));
    }

    #[test]
    pub fn test_pretty_int_domain_reference_bound_without_extra_parentheses() {
        let src = "
        given n : int
        find x : int(1..n)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();

        assert!(model.to_string().contains("find x: int(1..n)\n"));
    }

    #[test]
    pub fn test_parse_letting_index() {
        let src = "
        letting a be [ [ 1,2,3 ; int(1,2,4) ], [ 1,3,2 ; int(1,2,4) ], [ 3,2,1 ; int(1,2,4) ] ; int(-2..0) ]
        find b: int(1..5)
        such that
        b < a[-2,2],
        allDifferent(a[-2,..])
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let st = model.symbols();
        let a_decl = st.lookup(&Name::user("a")).unwrap();
        let a = a_decl.as_value_letting().unwrap().deref().clone();
        assert_eq!(
            a,
            matrix_expr!(
                matrix_expr!(1.into(), 2.into(), 3.into() ; domain_int!(1, 2, 4)),
                matrix_expr!(1.into(), 3.into(), 2.into() ; domain_int!(1, 2, 4)),
                matrix_expr!(3.into(), 2.into(), 1.into() ; domain_int!(1, 2, 4));
                domain_int!(-2..0)
            )
        )
    }

    #[test]
    pub fn test_parse_chained_and_multi_index() {
        let src = "
        find x : (bool, (bool, int(1..4)))
        such that
            x[2][1] = true,
            x[2,1] = true
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let constraints = model.constraints();
        assert_eq!(constraints.len(), 2);
        for constraint in constraints {
            let Expression::Eq(_, lhs, _) = constraint else {
                conjure_cp_core::bug!("expected an equality constraint");
            };
            assert_eq!(lhs.return_type(), ReturnType::Bool);
        }
    }

    #[test]
    pub fn test_multi_dimensional_matrix_index_return_type() {
        let src = "
        find a : matrix indexed by [int(1..2), int(1..2)] of int(1..4)
        such that a[1,1] = 1
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let constraints = model.constraints();
        let Expression::Eq(_, lhs, _) = &constraints[0] else {
            conjure_cp_core::bug!("expected an equality constraint");
        };
        assert_eq!(lhs.return_type(), ReturnType::Int);
    }

    #[test]
    pub fn value_letting_retains_symbolic_integer_domain() {
        let src = "
        given v: int(1..)
        given b: int(1..)
        given r: int(1..)
        letting rv be r * v
        letting ceilrv be rv / b + toInt(rv % b != 0)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let symbols = model.symbols();

        for name in ["rv", "ceilrv"] {
            let declaration = symbols.lookup(&Name::user(name)).unwrap();
            assert!(
                declaration.domain().is_some(),
                "{name} should have a domain"
            );
            assert!(matches!(
                declaration.kind().deref(),
                DeclarationKind::ValueLetting(_, Some(_))
            ));
        }
        drop(symbols);

        let (params, _source_map) = parse_essence(
            "
            letting v be 8
            letting b be 28
            letting r be 14
            ",
        )
        .unwrap();
        let model = conjure_cp_core::instantiate::instantiate_model(model, params).unwrap();
        let symbols = model.symbols();
        let rv = symbols.lookup(&Name::user("rv")).unwrap();
        assert_eq!(
            rv.domain().unwrap().resolve().unwrap().as_ref(),
            domain_int!(112).resolve().unwrap().as_ref()
        );
    }

    #[test]
    pub fn test_parse_table_in_quantifier() {
        let src = "
        find x, y, z : int(1..3)
        such that forAll i : int(1..1) . table([x,y,z], [[1,2,3]])
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let constraints = model.constraints();
        assert_eq!(constraints.len(), 1);

        let Expression::And(_, comprehension_expr) = &constraints[0] else {
            conjure_cp_core::bug!("expected forAll to parse as an And over a comprehension");
        };
        let Expression::Comprehension(_, comprehension) = comprehension_expr.as_ref() else {
            conjure_cp_core::bug!("expected forAll body to be a comprehension");
        };

        assert!(matches!(
            comprehension.return_expression,
            Expression::Table(_, _, _)
        ));
    }

    #[test]
    pub fn test_parse_objective_statement() {
        let src = "
        find cost : int(0..10)
        minimising cost
        such that cost = 5
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        assert!(matches!(
            model.objective.as_ref().unwrap().direction,
            conjure_cp_core::ast::OptimiseDirection::Minimising
        ));

        let st = model.symbols();
        let objective = model.objective.as_ref().unwrap();
        let cost = st.lookup(&Name::user("cost")).unwrap();
        assert_eq!(
            objective.expression,
            Expression::Atomic(Metadata::new(), Atom::new_ref(cost))
        );
    }

    #[test]
    pub fn test_parse_pareto_in_dominance_relation() {
        let src = "
        find x : int(0..3)

        dominance relation
            pareto(minimising x)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let st = model.symbols();
        let x = st.lookup(&Name::user("x")).unwrap();
        let x_e = Expression::Atomic(Metadata::new(), Atom::new_ref(x.clone()));
        let x_prev = Expression::FromSolution(Metadata::new(), Moo::new(Atom::new_ref(x)));

        assert_eq!(
            model.dominance,
            Some(Expression::DominanceRelation(
                Metadata::new(),
                Moo::new(Expression::And(
                    Metadata::new(),
                    Moo::new(matrix_expr!(
                        Expression::Leq(
                            Metadata::new(),
                            Moo::new(x_e.clone()),
                            Moo::new(x_prev.clone())
                        ),
                        Expression::Lt(Metadata::new(), Moo::new(x_e), Moo::new(x_prev))
                    ))
                ))
            ))
        );
    }

    #[test]
    pub fn test_parse_pareto_with_mixed_directions() {
        let src = "
        find x : int(0..3)
        find y : int(0..3)

        dominance relation
            pareto(minimising x, maximising y)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let st = model.symbols();
        let x = st.lookup(&Name::user("x")).unwrap();
        let y = st.lookup(&Name::user("y")).unwrap();
        let x_e = Expression::Atomic(Metadata::new(), Atom::new_ref(x.clone()));
        let y_e = Expression::Atomic(Metadata::new(), Atom::new_ref(y.clone()));
        let x_prev = Expression::FromSolution(Metadata::new(), Moo::new(Atom::new_ref(x)));
        let y_prev = Expression::FromSolution(Metadata::new(), Moo::new(Atom::new_ref(y)));

        assert_eq!(
            model.dominance,
            Some(Expression::DominanceRelation(
                Metadata::new(),
                Moo::new(Expression::And(
                    Metadata::new(),
                    Moo::new(matrix_expr!(
                        Expression::Leq(
                            Metadata::new(),
                            Moo::new(x_e.clone()),
                            Moo::new(x_prev.clone())
                        ),
                        Expression::Geq(
                            Metadata::new(),
                            Moo::new(y_e.clone()),
                            Moo::new(y_prev.clone())
                        ),
                        Expression::Or(
                            Metadata::new(),
                            Moo::new(matrix_expr!(
                                Expression::Lt(Metadata::new(), Moo::new(x_e), Moo::new(x_prev)),
                                Expression::Gt(Metadata::new(), Moo::new(y_e), Moo::new(y_prev))
                            ))
                        )
                    ))
                ))
            ))
        );
    }

    #[test]
    pub fn test_parse_pareto_over_expression_component() {
        let src = "
        find x : int(0..3)

        dominance relation
            pareto(minimising x + 1)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();
        let st = model.symbols();
        let x = st.lookup(&Name::user("x")).unwrap();
        let x_e = Expression::Atomic(Metadata::new(), Atom::new_ref(x.clone()));
        let x_prev = Expression::FromSolution(Metadata::new(), Moo::new(Atom::new_ref(x)));
        let one = Expression::Atomic(Metadata::new(), 1.into());
        let current = Expression::Sum(
            Metadata::new(),
            Moo::new(matrix_expr!(x_e.clone(), one.clone())),
        );
        let previous = Expression::Sum(Metadata::new(), Moo::new(matrix_expr!(x_prev, one)));

        assert_eq!(
            model.dominance,
            Some(Expression::DominanceRelation(
                Metadata::new(),
                Moo::new(Expression::And(
                    Metadata::new(),
                    Moo::new(matrix_expr!(
                        Expression::Leq(
                            Metadata::new(),
                            Moo::new(current.clone()),
                            Moo::new(previous.clone())
                        ),
                        Expression::Lt(Metadata::new(), Moo::new(current), Moo::new(previous))
                    ))
                ))
            ))
        );
    }

    #[test]
    fn test_parse_application_uses_the_callee_type() {
        let relation = "
        find r : relation of (int(1..2) * int(1..2))
        such that r(1,1)
        ";
        let (model, _) = parse_essence(relation).unwrap();
        let constraints = model.constraints();
        assert!(matches!(&constraints[0], Expression::In(_, _, _)));

        let function = "
        find r : function tuple(int(1..2), int(1..2)) --> int(1..3)
        such that r(1,1) = 3
        ";
        let (model, _) = parse_essence(function).unwrap();
        let constraints = model.constraints();
        let Expression::Eq(_, lhs, _) = &constraints[0] else {
            conjure_cp_core::bug!("expected equality");
        };
        let Expression::Image(_, _, key) = lhs.as_ref() else {
            conjure_cp_core::bug!("expected a function application");
        };
        assert!(matches!(
            key.as_ref(),
            Expression::AbstractLiteral(_, conjure_cp_core::ast::AbstractLiteral::Tuple(fields))
                if fields.len() == 2
        ));
    }

    #[test]
    pub fn test_parse_permutation_domain_literal_and_operators() {
        let src = "
        find p : permutation (numMoved 3) of int(1..5)
        letting q be permutation((1,2,3),(4,5))
        find x, y : int(1..5)
        such that y = image(p, x)
        such that inverse(p, q)
        such that q = permInverse(p)
        such that y = image(compose(p, q), x)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();

        let st = model.symbols();
        let p = st.lookup(&Name::user("p")).unwrap();
        let ground = p.domain().unwrap().resolve().unwrap();
        let conjure_cp_core::ast::GroundDomain::Permutation(attrs, inner) = ground.as_ref() else {
            conjure_cp_core::bug!("expected a permutation domain, got {ground}");
        };
        assert_eq!(attrs.num_moved, range!(3));
        assert_eq!(**inner, *domain_int!(1..5).resolve().unwrap());

        let constraints = model.constraints();
        assert_eq!(constraints.len(), 4);
        assert!(matches!(constraints[0], Expression::Eq(_, _, _)));
        assert!(matches!(constraints[1], Expression::Inverse(_, _, _)));
        assert!(matches!(constraints[2], Expression::Eq(_, _, _)));
        let Expression::Eq(_, _, rhs) = &constraints[2] else {
            conjure_cp_core::bug!("expected equality for the inverse constraint")
        };
        assert!(matches!(rhs.as_ref(), Expression::PermInverse(_, _)));
        assert!(matches!(constraints[3], Expression::Eq(_, _, _)));
        let Expression::Eq(_, _, rhs) = &constraints[3] else {
            conjure_cp_core::bug!("expected equality for the composition constraint")
        };
        let Expression::Image(_, compose_expr, _) = rhs.as_ref() else {
            conjure_cp_core::bug!("expected an image of the composed permutations")
        };
        assert!(matches!(
            compose_expr.as_ref(),
            Expression::Compose(_, _, _)
        ));
    }

    #[test]
    pub fn test_parse_permutation_unattributed_domain_and_empty_literal() {
        // Check the empty permutation literal directly. It has no elements
        // from which to infer the domain of q.
        let src = "
        find p : permutation of int(1..3)
        letting q be permutation()
        find x : int(1..3)
        such that x = image(p, 1)
        ";

        let (model, _source_map) = parse_essence(src).unwrap();

        let st = model.symbols();
        let p = st.lookup(&Name::user("p")).unwrap();
        let ground = p.domain().unwrap().resolve().unwrap();
        let conjure_cp_core::ast::GroundDomain::Permutation(attrs, _) = ground.as_ref() else {
            conjure_cp_core::bug!("expected a permutation domain, got {ground}");
        };
        assert_eq!(attrs.num_moved, conjure_cp_core::ast::Range::Unbounded);

        let q_decl = st.lookup(&Name::user("q")).unwrap();
        let q = q_decl.as_value_letting().unwrap().deref().clone();
        assert_eq!(
            q,
            Expression::AbstractLiteral(
                Metadata::new(),
                conjure_cp_core::ast::AbstractLiteral::Permutation(vec![])
            )
        );
    }
}
