use std::collections::{BTreeMap, BTreeSet};

use conjure_cp::ast::{AbstractLiteral, Literal, Name};
use conjure_cp::pipeline::{Config, Pipeline};
use conjure_cp::settings::{
    self, Heuristic, MinionPreprocessingLevel, QuantifiedExpander, SolverFamily,
};
use conjure_cp::solutions::SolutionOptions;
use conjure_cp_rules as _;

const PARAMETERISED: &str =
    "language Essence 1.3\ngiven n : int\nfind x : int(1..3)\nsuch that x <= n";

fn all_solutions() -> SolutionOptions {
    SolutionOptions {
        number_of_solutions: 0,
        ..Default::default()
    }
}

fn optimisation_solvers() -> Vec<SolverFamily> {
    vec![
        SolverFamily::Minion,
        #[cfg(any(feature = "sat-batsat", feature = "sat-cadical"))]
        SolverFamily::Sat,
        #[cfg(feature = "z3")]
        SolverFamily::Z3,
    ]
}

#[test]
fn the_limit_counts_distinct_optima_and_keeps_a_witness() {
    for solver in optimisation_solvers() {
        let pipeline = Pipeline::new(Config {
            solver,
            ..Default::default()
        })
        .unwrap();
        let model = pipeline
            .compile(
                "find x : int(1..3)\nfindAux y : int(1..3)\nmaximising 2*y+1",
                None,
            )
            .unwrap();
        for (limit, expected) in [(1, 1), (2, 2), (3, 3), (4, 3), (0, 3)] {
            let solutions = pipeline
                .solve(
                    model.clone(),
                    &SolutionOptions {
                        number_of_solutions: limit,
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut seen = BTreeSet::new();
            for solution in &solutions {
                let Literal::Int(x) = solution[&Name::user("x")] else {
                    conjure_cp::bug!("expected integer x")
                };
                assert!(seen.insert(x), "{solver:?} repeated x = {x}");
                assert_eq!(solution[&Name::user("y")], Literal::Int(3));
            }
            assert_eq!(solutions.len(), expected, "{solver:?}, limit {limit}");
        }
    }
}

#[test]
fn optimisation_handles_constant_and_undefined_objectives() {
    for solver in optimisation_solvers() {
        let pipeline = Pipeline::new(Config {
            solver,
            ..Default::default()
        })
        .unwrap();
        for (source, count) in [
            ("find a,b : bool\nminimising 10", 4),
            ("find a,b : bool\nmaximising toInt(a)", 2),
            ("findAux a : bool\nminimising 3", 1),
            ("find x : int(1..2)\nsuch that x = 2\nmaximising 2/(2-x)", 0),
            ("find s : set (size 1) of int(1..3)\nminimising |s|", 3),
        ] {
            let model = pipeline.compile(source, None).unwrap();
            let answers = pipeline.solve(model, &all_solutions()).unwrap();
            assert_eq!(answers.len(), count, "{solver:?}, {source}");
        }
    }
}

#[test]
fn an_interrupted_optimisation_cannot_report_a_complete_answer() {
    for solver in optimisation_solvers() {
        let pipeline = Pipeline::new(Config {
            solver,
            solver_timeout: Some(std::time::Duration::ZERO),
            ..Default::default()
        })
        .unwrap();
        let model = pipeline
            .compile(
                "find x,y : int(1..3)\nsuch that x != y\nmaximising x+y",
                None,
            )
            .unwrap();
        let error = pipeline.solve(model, &all_solutions()).unwrap_err();
        assert!(
            error.to_string().contains("incomplete"),
            "{solver:?}, {error}"
        );
    }
}

fn solve_parameterised(solver: SolverFamily) {
    let pipeline = Pipeline::new(Config {
        solver,
        ..Default::default()
    })
    .unwrap();
    let model = pipeline
        .compile(PARAMETERISED, Some("language Essence 1.3\nletting n be 2"))
        .unwrap();
    let solutions = pipeline.solve(model, &all_solutions()).unwrap();
    let values: BTreeSet<_> = solutions
        .iter()
        .map(|solution| match solution.get(&Name::user("x")).unwrap() {
            Literal::Int(value) => *value,
            value => conjure_cp::bug!("expected integer x, got {value}"),
        })
        .collect();
    assert_eq!(values, BTreeSet::from([1, 2]));
    assert_eq!(solutions.len(), 2);
}

#[test]
fn minion_compiles_and_solves_source_and_parameters_in_memory() {
    solve_parameterised(SolverFamily::Minion);
}

/// Check the suggested replacement for each retired spelling.
#[test]
fn essence_uses_full_global_names_and_ordinary_ordering() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for (comparison, replacement) in [
        ("gcc([x],[1],[1])", "globalCardinality"),
        ("gccweak([x],[1],[1])", "globalCardinality"),
        ("catchUndef([1][x], 2) = 2", "catchUndefined"),
        ("allDiff([x,1])", "allDifferent"),
        ("allDiffExcept([x,1],0)", "allDifferentExcept"),
        ("alldiff_except([x,1],0)", "allDifferentExcept"),
        ("alldifferent_except([x,1],0)", "allDifferentExcept"),
        ("atleast([x],[1],[0])", "atLeast"),
        ("atmost([x],[1],[0])", "atMost"),
        ("negative_table([x],[[1]])", "negativeTable"),
        ("[x] <lex [1]", "<"),
        ("[x] <=lex [1]", "<="),
        ("[x] >lex [1]", ">"),
        ("[x] >=lex [1]", ">="),
    ] {
        let source = format!("find x : int(0..1) such that {comparison}");
        let error = pipeline.parse(&source).expect_err(comparison);
        assert!(
            error.to_string().contains(&format!("Use '{replacement}'")),
            "{comparison}: {error}"
        );
    }
}

/// A retired name used as an argument or a declared scalar gets the usual diagnostic.
#[test]
fn retired_names_follow_normal_lookup() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for (source, expected) in [
        (
            "letting f be function(0 --> true) such that f(allDiff)",
            "The identifier 'allDiff' is not defined",
        ),
        (
            "find allDiff : int(0..1) such that allDiff(0)",
            "Cannot apply a value of type",
        ),
    ] {
        let error = pipeline.parse(source).expect_err(source);
        assert!(error.to_string().contains(expected), "{error}");
    }
}

/// Check that the source operators keep their full names in serialised models.
#[test]
fn full_operator_names_in_the_ast() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for (source, variant) in [
        ("catchUndefined(true, false)", "CatchUndefined"),
        ("allDifferent([1,2])", "AllDifferent"),
        ("allDifferentExcept([1,2],0)", "AllDifferentExcept"),
        (
            "globalCardinality([1],function(1 --> 1))",
            "GlobalCardinality",
        ),
        ("atLeast([1],function(1 --> 1))", "AtLeast"),
        ("atMost([1],function(1 --> 1))", "AtMost"),
        ("negativeTable([1],[[2]])", "NegativeTable"),
    ] {
        let model = pipeline.parse(&format!("such that {source}")).unwrap();
        let ast = serde_json::to_value(&model.constraints()[0]).unwrap();
        assert!(ast.get(variant).is_some(), "{source}: {ast}");
    }
}

/// A declared variable adjacent to a comparison still takes precedence.
#[test]
fn lex_is_a_valid_identifier() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    pipeline
        .parse("find x, lex : int(0..1) such that x <=lex")
        .unwrap();
}

/// Preserve the canonical spelling when printing and reparsing a model.
#[test]
fn catch_undefined_roundtrips() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    let source = "find i : int(0..1) such that catchUndefined([1][i], 2) = 2";
    let model = pipeline.parse(source).unwrap();
    let printed = model.to_string();
    assert!(printed.contains("catchUndefined("));
    pipeline.parse(&printed).unwrap();
}

/// Each constructor survives printing and parsing, including unary rows.
#[test]
fn collection_comprehensions_roundtrip() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for value in [
        "[i | i : int(1..2)]",
        "{i | i : int(1..2)}",
        "mset(i | i <- [1,1,2])",
        "sequence(i | i <- [2,1,2])",
        "function((i,i+1) | i : int(1..2))",
        "function(p | p <- [(1,2),(2,3)])",
        "relation((i) | i : int(1..2))",
        "relation((i,i+1) | i : int(1..2))",
        "partition({i} | i : int(1..2))",
        "permutation((i,i+1) | i : int(1,3))",
    ] {
        let source = format!("letting xs be {value}");
        let printed = pipeline.parse(&source).unwrap().to_string();
        assert_eq!(pipeline.parse(&printed).unwrap().to_string(), printed);
    }
}

/// The constructor determines the shape expected for each generated value.
#[test]
fn collection_comprehensions_check_return_values() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for (constructor, message) in [
        ("function(i", "pair"),
        ("relation(i", "tuple"),
        ("partition(i", "set for each part"),
        ("permutation((i,true)", "same type"),
    ] {
        let source = format!("letting xs be {constructor} | i : int(1..2))");
        let error = pipeline.parse(&source).expect_err("invalid return value");
        assert!(error.to_string().contains(message), "{error}");
    }
}

/// Counts are non-negative integers indexed by the type of the input elements.
#[test]
fn occurrence_constraints_take_functions() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for op in ["globalCardinality", "atLeast", "atMost"] {
        for bounds in [
            "function()",
            "function(1 --> x, 0 --> 1-x)",
            "function(i --> x+i | i : int(0..1), i <= x)",
        ] {
            let source = format!("find x : int(0..1) such that {op}([x], {bounds})");
            let printed = pipeline.parse(&source).unwrap().to_string();
            assert!(printed.contains("function("), "{printed}");
            pipeline.parse(&printed).unwrap();
        }
        for invalid in [
            "[1], [1]",
            "[(1,1)]",
            "function(true --> 1)",
            "function(1 --> true)",
            "function(1 --> 0, 0 --> false)",
            "function(1 --> -1)",
            "function(i --> true | i : int(0..1))",
        ] {
            let source = format!("find x : int(0..1) such that {op}([x], {invalid})");
            let error = pipeline.parse(&source).expect_err(invalid);
            assert!(error.to_string().contains(op), "{error}");
        }
    }
}

/// Reject repeated values before a solver or an implied sum can use them.
#[test]
fn global_cardinality_requires_distinct_values() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    for (declaration, counts) in [
        ("", "function(1 --> x, 1 --> 0)"),
        (
            "letting f be function(1 --> x, 1 --> 0) letting alias be f",
            "alias",
        ),
        ("", "function(i % 2 --> x | i : int(1,3))"),
    ] {
        let source =
            format!("find x : int(0..1) {declaration} such that globalCardinality([x], {counts})");
        let error = pipeline.compile(&source, None).expect_err("repeated value");
        assert!(
            error.to_string().contains("globalCardinality")
                && error.to_string().contains("repeated value 1"),
            "{error}"
        );
    }
}

/// Check both Minion choices and the compact default at every preprocessing level.
#[test]
fn minion_gcc_rules_select_the_propagator_and_preserve_solutions() {
    let source = "find x, y : int(0..1)
                  find zeros : int(0..2)
                  such that globalCardinality([x,y], function(0 --> zeros, 1 --> 1))";
    for (heuristic, choice, constraint) in [
        (Heuristic::Compact, 0, "gcc("),
        (Heuristic::All, 0, "gcc("),
        (Heuristic::All, 1, "gccweak("),
    ] {
        for level in [
            MinionPreprocessingLevel::Gac,
            MinionPreprocessingLevel::None,
            MinionPreprocessingLevel::SacBoundsLimit,
        ] {
            let pipeline = Pipeline::new(Config {
                heuristic,
                minion_discrete_threshold: Some(10),
                minion_preprocessing_level: level,
                ..Default::default()
            })
            .unwrap();
            let file = tempfile::NamedTempFile::new().unwrap();
            let model = pipeline.with_settings(|| {
                settings::begin_heuristic_all_choices(vec![choice]);
                let model = pipeline.compile(source, None).unwrap();
                if heuristic == Heuristic::All {
                    let decisions = settings::heuristic_all_choices();
                    assert_eq!(decisions.len(), 1);
                    assert_eq!(
                        decisions[0].options,
                        ["gcc_to_minion_gcc", "gcc_to_minion_gccweak"]
                    );
                }
                model
            });
            let solutions = pipeline
                .solve(
                    model,
                    &SolutionOptions {
                        solver_input_file: Some(file.path().to_path_buf()),
                        ..all_solutions()
                    },
                )
                .unwrap();
            let input = std::fs::read_to_string(file.path()).unwrap();
            assert!(input.lines().any(|line| line.starts_with(constraint)));
            assert_eq!(solutions.len(), 2);
            for (x, y) in [(0, 1), (1, 0)] {
                assert!(solutions.contains(&BTreeMap::from([
                    (Name::user("x"), Literal::Int(x)),
                    (Name::user("y"), Literal::Int(y)),
                    (Name::user("zeros"), Literal::Int(1)),
                ])));
            }
        }
    }
}

fn check_constant_models(solver: SolverFamily) {
    let pipeline = Pipeline::new(Config {
        solver,
        ..Default::default()
    })
    .unwrap();
    let satisfiable = pipeline.compile("such that true", None).unwrap();
    assert_eq!(
        pipeline.solve(satisfiable, &all_solutions()).unwrap(),
        vec![BTreeMap::new()]
    );
    let unsatisfiable = pipeline.compile("such that false", None).unwrap();
    assert!(
        pipeline
            .solve(unsatisfiable, &all_solutions())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn minion_distinguishes_empty_assignments_from_unsatisfiable_constant_models() {
    check_constant_models(SolverFamily::Minion);
}

#[cfg(any(feature = "sat-batsat", feature = "sat-cadical"))]
#[test]
fn sat_distinguishes_empty_assignments_from_unsatisfiable_constant_models() {
    check_constant_models(SolverFamily::Sat);
}

#[test]
fn solutions_reconstruct_structured_values_and_remove_auxiliaries() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    let model = pipeline
        .compile("find s : set (size 1) of int(1..2)", None)
        .unwrap();
    let solutions = pipeline.solve(model, &all_solutions()).unwrap();
    assert_eq!(solutions.len(), 2);
    for solution in &solutions {
        assert_eq!(solution.len(), 1);
        assert!(matches!(
            solution.get(&Name::user("s")),
            Some(Literal::AbstractLiteral(AbstractLiteral::Set(_)))
        ));
    }
    for value in [1, 2] {
        assert!(
            solutions
                .iter()
                .any(|solution| solution.get(&Name::user("s"))
                    == Some(&Literal::AbstractLiteral(AbstractLiteral::Set(vec![
                        Literal::Int(value)
                    ]))))
        );
    }
}

#[cfg(any(feature = "sat-batsat", feature = "sat-cadical"))]
#[test]
fn sat_compiles_and_solves_source_and_parameters_in_memory() {
    solve_parameterised(SolverFamily::Sat);
}

#[test]
fn invalid_rules_and_input_return_errors_and_allow_the_next_run() {
    let error = Pipeline::new(Config {
        extra_rule_sets: vec!["nonexistent-fuzzer-rules".into()],
        ..Default::default()
    })
    .err()
    .unwrap();
    assert!(error.to_string().contains("could not resolve rule sets"));

    let pipeline = Pipeline::new(Config::default()).unwrap();
    assert!(pipeline.parse("find x : int(").is_err());
    assert!(pipeline.compile(PARAMETERISED, None).is_err());
    let model = pipeline.compile("find x : bool", None).unwrap();
    assert_eq!(pipeline.solve(model, &all_solutions()).unwrap().len(), 2);
}

#[test]
fn native_file_parsing_and_io_errors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("model.essence");
    std::fs::write(&path, "find x : bool").unwrap();
    let pipeline = Pipeline::new(Config::default()).unwrap();
    let model = pipeline.parse_file(&path).unwrap();
    let model = pipeline.rewrite(model).unwrap();
    assert_eq!(pipeline.solve(model, &all_solutions()).unwrap().len(), 2);
    assert!(
        pipeline
            .parse_file(directory.path().join("missing.essence"))
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_return_io_errors_without_panicking() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join(OsString::from_vec(b"missing-\xff.essence".to_vec()));
    let pipeline = Pipeline::new(Config::default()).unwrap();
    assert!(pipeline.parse_file(path).is_err());
}

#[test]
fn models_from_another_pipeline_are_rejected() {
    let first = Pipeline::new(Config::default()).unwrap();
    let second = Pipeline::new(Config::default()).unwrap();
    let model = first.parse("find x : bool").unwrap();
    let error = second.rewrite(model).err().unwrap();
    assert!(error.to_string().contains("different pipeline context"));

    let model = first.compile("find x : bool", None).unwrap();
    let error = second.solve(model, &all_solutions()).err().unwrap();
    assert!(error.to_string().contains("different pipeline context"));
}

#[cfg(any(feature = "sat-batsat", feature = "sat-cadical"))]
#[test]
fn interleaved_solver_families_use_their_own_configuration() {
    let minion = Pipeline::new(Config::default()).unwrap();
    let sat = Pipeline::new(Config {
        solver: SolverFamily::Sat,
        ..Default::default()
    })
    .unwrap();
    let source = "find x : bool";
    let minion_model = minion.compile(source, None).unwrap();
    let sat_model = sat.compile(source, None).unwrap();
    let minion_solutions = minion.solve(minion_model, &all_solutions()).unwrap();
    let sat_solutions = sat.solve(sat_model, &all_solutions()).unwrap();
    assert_eq!(minion_solutions.len(), 2);
    assert_eq!(sat_solutions.len(), 2);
    for value in [false, true] {
        let expected = std::collections::BTreeMap::from([(Name::user("x"), Literal::Bool(value))]);
        assert!(minion_solutions.contains(&expected));
        assert!(sat_solutions.contains(&expected));
    }
    assert!(
        minion_solutions
            .iter()
            .all(|solution| sat_solutions.contains(solution))
    );
}

#[test]
fn optimisation_retains_the_optimum() {
    let pipeline = Pipeline::new(Config::default()).unwrap();
    let model = pipeline
        .compile("find x : int(0..5)\nmaximising x", None)
        .unwrap();
    let solutions = pipeline.solve(model, &SolutionOptions::default()).unwrap();
    assert_eq!(solutions.len(), 1);
    assert_eq!(solutions[0].get(&Name::user("x")), Some(&Literal::Int(5)));
}

#[test]
fn dominance_rewrites_use_the_pipeline_settings_during_solving() {
    settings::with_saved_settings(|| {
        settings::set_current_solver_family(SolverFamily::Z3);
        settings::set_current_rewriter(settings::Rewriter::Rewrite(
            settings::RewriteConfig::baseline(),
        ));
        let pipeline = Pipeline::new(Config::default()).unwrap();
        let model = pipeline
            .compile(
                "find x : bool\ndominance relation (!x) /\\ fromSolution(x)",
                None,
            )
            .unwrap();
        let solutions = pipeline.solve(model, &all_solutions()).unwrap();
        assert_eq!(solutions.len(), 1);
        assert_eq!(
            solutions[0].get(&Name::user("x")),
            Some(&Literal::Bool(false))
        );
        assert_eq!(settings::current_solver_family(), SolverFamily::Z3);
        assert_eq!(
            settings::current_rewriter(),
            settings::Rewriter::Rewrite(settings::RewriteConfig::baseline())
        );
    });
}

#[test]
fn solver_backed_comprehensions_work_on_a_fresh_thread() {
    std::thread::spawn(|| {
        assert_eq!(settings::try_current_solver_family(), None);
        let pipeline = Pipeline::new(Config {
            comprehension_expander: QuantifiedExpander::ViaSolver,
            ..Default::default()
        })
        .unwrap();
        let model = pipeline
            .compile(
                "find x : int(1..3)\nsuch that x = sum([i | i : int(1..2)])",
                None,
            )
            .unwrap();
        let solutions = pipeline.solve(model, &all_solutions()).unwrap();
        assert_eq!(solutions.len(), 1);
        assert_eq!(solutions[0].get(&Name::user("x")), Some(&Literal::Int(3)));
        assert_eq!(settings::try_current_solver_family(), None);
    })
    .join()
    .unwrap();
}

#[cfg(not(feature = "z3"))]
#[test]
fn selecting_z3_without_the_feature_returns_an_error() {
    let error = Pipeline::new(Config {
        solver: SolverFamily::Z3,
        ..Default::default()
    })
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("Z3 solver support was not compiled in")
    );
}

#[cfg(not(any(
    feature = "sat-batsat",
    all(feature = "sat-cadical", not(target_family = "wasm"))
)))]
#[test]
fn selecting_sat_without_a_backend_returns_an_error() {
    let error = Pipeline::new(Config {
        solver: SolverFamily::Sat,
        ..Default::default()
    })
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("SAT solver support was not compiled in")
    );
}
