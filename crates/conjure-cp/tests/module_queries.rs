//! End-to-end checks on when module queries are opened and how they are refined.

use std::{fmt::Write as _, time::Duration};

use conjure_cp::{
    ast::{Literal, Name},
    pipeline::{Config, Pipeline},
    settings::{self, Heuristic, SolverFamily},
    solutions::SolutionOptions,
};
use conjure_cp_rules as _;

#[test]
fn discarded_arguments_do_not_open_shared_definitions() {
    // Each family has over a trillion leaves if expanded, including when
    // following an alias, a captured letting, or a member selection.
    let mut source = String::from(
        "letting first(x,y) be x
         letting f0(x) be x
         letting A0(x) be module { find y : int(1..x) }
         letting B0(x) be module { letting k be x }
         letting h0(x) be B0(x).k\n",
    );
    for i in 0..40 {
        let j = i + 1;
        writeln!(source, "letting f{j}(x) be f{i}(x)+f{i}(x)").unwrap();
        writeln!(
            source,
            "letting A{j}(x) be module {{ such that solve(A{i}(x),sat),solve(A{i}(x+1),sat) }}"
        )
        .unwrap();
        writeln!(
            source,
            "letting B{j}(x) be module {{ letting k be B{i}(x).k+B{i}(x+1).k }}"
        )
        .unwrap();
        writeln!(source, "letting h{j}(x) be h{i}(x)+h{i}(x)").unwrap();
    }
    source.push_str(
        "letting C(x) be module { letting k be f40(x) such that f40(1) = x }
         letting qa be solve(A40(1),count)
         letting qb be B40(1).k
         letting qc be solve(C(f40(1)),count)
         letting qh be h40(1)
         letting qk be C(1).k
         find n : int(0..7)
         such that n=first(7,qa), n=first(7,qb), n=first(7,qc), n=first(7,qh), n=first(7,qk)",
    );
    let p = Pipeline::new(Config {
        heuristic: Heuristic::All,
        ..Config::default()
    })
    .unwrap();
    p.with_settings(|| {
        let m = p.compile(&source, None).unwrap();
        assert!(settings::heuristic_all_choices().is_empty());
        let answers = p.solve(m, &SolutionOptions::default()).unwrap();
        assert_eq!(answers[0][&Name::user("n")], Literal::Int(7));
    });

    // We do need the outer count. Checking the definedness of its local
    // letting and forming a cache key must both leave the input unopened.
    source.push_str(
        "\nletting Holder(k) be module { letting unused be k find x : int(1..2) }
         such that solve(Holder(f40(solve(A0(1),count))),count)=2",
    );
    for index in [0, 1] {
        p.with_settings(|| {
            settings::begin_heuristic_all_choices(vec![index]);
            let model = p.compile(&source, None).unwrap();
            let choices = settings::heuristic_all_choices();
            assert_eq!(choices.len(), 1, "{choices:?}");
            assert_eq!(choices[0].selected, index);
            let answers = p.solve(model, &SolutionOptions::default()).unwrap();
            assert_eq!(answers[0][&Name::user("n")], Literal::Int(7));
        });
    }
}

#[test]
fn a_source_occurrence_has_one_choice_across_instantiation_and_rewriting() {
    let source = "letting M be module {find x : int(1..2)}
                  letting n be solve(M,count)
                  where n=2
                  find k : int(1..n)
                  such that k=n, k=solve(M,count)";
    let p = Pipeline::new(Config {
        heuristic: Heuristic::All,
        ..Config::default()
    })
    .unwrap();
    for indices in [[0, 0], [1, 0], [0, 1], [1, 1]] {
        p.with_settings(|| {
            settings::begin_heuristic_all_choices(indices.to_vec());
            let m = p.compile(source, None).unwrap();
            // The backend must not have to answer the query in k's bound
            // again, even when solving outside this compilation scope.
            let k = m.symbols().lookup(&Name::user("k")).unwrap();
            assert!(k.domain().unwrap().as_ground().is_some());
            let choices = settings::heuristic_all_choices();
            assert_eq!(choices.len(), 2, "{choices:?}");
            for (choice, index) in choices.iter().zip(indices) {
                assert_eq!(choice.selected, index);
                assert!(choice.options[0].starts_with("fold solve(M, count)"));
                assert!(choice.options[1].starts_with("separate solve(M, count)"));
            }
            let answers = p.solve(m, &SolutionOptions::default()).unwrap();
            assert_eq!(answers[0][&Name::user("k")], Literal::Int(2));
        });
    }
}

#[test]
fn separate_search_counts_all_optimal_projections_even_with_an_outer_limit() {
    for solver in [
        SolverFamily::Minion,
        #[cfg(any(feature = "sat-batsat", feature = "sat-cadical"))]
        SolverFamily::Sat,
        #[cfg(feature = "z3")]
        SolverFamily::Z3,
    ] {
        let p = Pipeline::new(Config {
            solver,
            module_queries: vec!["separate".parse().unwrap()],
            ..Config::default()
        })
        .unwrap();
        let m = p
            .compile(
                "letting M be module {
                 find x,y : int(1..4)
                 findAux h : int(1..2)
                 such that x+y >= 5
                 minimising x+y
             }
             find n : int(0..8)
             such that n=solve(M,count), |solve(M,all)|=n, solve(M,sat)",
                None,
            )
            .unwrap();
        let answers = p.solve(m, &SolutionOptions::default()).unwrap();
        assert_eq!(answers[0][&Name::user("n")], Literal::Int(4), "{solver:?}");
    }
}

#[test]
fn a_failed_search_is_not_an_empty_answer() {
    let p = Pipeline::new(Config {
        solver_timeout: Some(Duration::ZERO),
        module_queries: vec!["separate".parse().unwrap()],
        ..Config::default()
    })
    .unwrap();
    let err = p
        .compile(
            "letting M be module {find x,y : int(1..5) such that x<y maximising x+y}
         such that solve(M,count)=0",
            None,
        )
        .unwrap_err();
    let diagnostic = format!("{err:#}");
    assert!(diagnostic.contains("solve(M, count)"), "{diagnostic}");
    assert!(diagnostic.contains("incomplete"), "{diagnostic}");
}
