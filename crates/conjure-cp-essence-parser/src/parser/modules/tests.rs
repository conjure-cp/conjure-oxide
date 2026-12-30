use crate::parse_essence;
use conjure_cp_core::ast::{
    Expression as E, LettingApplication, Literal, Model, Name, SerdeModel, Typeable,
    UnresolvedDomain, eval_constant, module::Kind,
};
use std::fmt::Write as _;

fn parse(source: &str) -> Model {
    parse_essence(source)
        .unwrap_or_else(|err| conjure_cp_core::bug!("{err}"))
        .0
}

fn value(m: &Model, name: &str) -> E {
    m.symbols()
        .lookup(&Name::user(name))
        .unwrap()
        .as_value_letting()
        .unwrap()
        .clone()
}

fn call(m: &Model, name: &str) -> LettingApplication {
    let E::LettingApplication(_, app) = value(m, name) else {
        conjure_cp_core::bug!("expected an application for {name}")
    };
    app.as_ref().clone()
}

#[test]
fn a_domain_alias_does_not_reintroduce_hidden_constructors_in_a_module() {
    let m = parse(
        r#"
        letting X be domain variant { k : bool, skip }
        letting M be module {
            letting k be 7
            letting Alias be domain X
            letting N(T) be module {
                letting z be k + 1
                find v : T
            }
            letting answer be N(Alias).z
        }
        letting result be M.answer
    "#,
    );
    assert_eq!(
        value(&m, "result").return_type(),
        conjure_cp_core::ast::ReturnType::Int
    );
    parse(&m.to_string());
}

#[test]
fn printing_preserves_queries_members_and_choices() {
    let m = parse(
        "
        letting M(n) be module {
            where n > 0
            letting D be domain int(1..n)
            letting two be 2
            letting f(x) be n+x
            find y : D
        }
        letting A be M(5)
        letting d be A.D
        letting k be A.two
        letting a be A.f(1)
        letting b be solve(M(n be 2), count)
        letting c be solve(A, all)
        find y : M(2).D
        find r be M(3)
        findAux s be A
        such that solve(A,sat), y = r.SAT.y
    ",
    );
    let printed = m.to_string();
    for fragment in [
        "letting M(n) be module",
        "letting A be M(5)",
        "A.two",
        "A.f(1)",
        "solve(M(n be 2), count)",
        "solve(A, all)",
        "find y: M(2).D",
        "find r be M(3)",
        "findAux s be A",
        "solve(A, sat)",
    ] {
        assert!(printed.contains(fragment), "lost {fragment} in {printed}");
    }
    assert_eq!(printed.matches("where").count(), 1);
    assert_eq!(parse(&printed).to_string(), printed);
    for (name, kind) in [
        ("k", Kind::Value),
        ("a", Kind::Value),
        ("b", Kind::Count),
        ("c", Kind::All),
    ] {
        let app = call(&m, name);
        assert_eq!(app.module.as_ref().unwrap().kind, kind);
        assert_eq!(app.result_type, value(&m, name).return_type());
    }
    for (name, kind) in [
        ("d", Kind::Domain),
        ("y", Kind::Domain),
        ("r", Kind::ChoiceDomain),
    ] {
        let d = m
            .symbols()
            .lookup(&Name::user(name))
            .unwrap()
            .domain()
            .unwrap();
        let Some(UnresolvedDomain::LettingApplication(app)) = d.as_unresolved() else {
            conjure_cp_core::bug!("expected a deferred domain for {name}")
        };
        assert_eq!(app.module.as_ref().unwrap().kind, kind);
    }
    assert_eq!(eval_constant(&value(&m, "a")), Some(Literal::Int(6)));
    assert_eq!(eval_constant(&value(&m, "b")), Some(Literal::Int(2)));
    assert_eq!(m.to_string(), printed);
}

#[test]
fn opening_a_query_keeps_nested_calls_and_freshens_local_decisions() {
    let m = parse(
        "
        letting Inner(n) be module { find y : int(1..n) }
        letting Outer(n) be module { find x : int(1..n) such that solve(Inner(x),sat) }
        letting a be solve(Outer(2),count)
        letting b be solve(Outer(3),count)
    ",
    );
    let (a, b) = (call(&m, "a"), call(&m, "b"));
    assert_eq!(a.function.ptr(), b.function.ptr());
    let generator = |app: &LettingApplication| {
        let E::Sum(_, list) = app.expand_value() else {
            conjure_cp_core::bug!("expected count")
        };
        let E::Comprehension(_, comp) = list.as_ref() else {
            conjure_cp_core::bug!("expected generator")
        };
        assert!(
            comp.return_expression
                .any_expression(|e| matches!(e, E::LettingApplication(..)))
        );
        comp.symbols.read().lookup_local(&Name::user("x")).unwrap()
    };
    assert_ne!(generator(&a), generator(&a));
    assert_eq!(eval_constant(&value(&m, "a")), Some(Literal::Int(2)));
    assert_eq!(eval_constant(&value(&m, "b")), Some(Literal::Int(3)));
}

#[test]
fn a_discarded_query_does_not_construct_the_exponential_tree() {
    let mut source = String::from(
        "letting first(x,y) be x\nletting M0(x) be module { find y : int(1..5) such that x=y }\n",
    );
    for i in 0..40 {
        writeln!(
            source,
            "letting M{}(x) be module {{ such that solve(M{i}(x),sat), solve(M{i}(x+1),sat) }}",
            i + 1
        )
        .unwrap();
    }
    source.push_str("letting result be first(7,solve(M40(1),count))");
    let m = parse(&source);
    assert!(m.to_string().contains("first(7, solve(M40(1), count))"));
    assert_eq!(eval_constant(&value(&m, "result")), Some(Literal::Int(7)));
}

#[test]
fn serialisation_reconnects_calls_without_source_files() {
    let m = parse(
        "
        letting k be 1
        letting M(n) be module {
            letting D be domain int(k..n)
            letting plus(x) be n+x
            letting xs be [i+1 | i : int(1..n)]
            find x : D
            such that x <= sum(xs)
            letting N be module { find y : D such that y=x }
            such that solve(N,sat)
            maximising x
        }
        letting A be M(3)
        letting z be A.plus(2)
        letting total be sum(A.xs)
        letting n be solve(A,count)
        find y : A.D
        find r be A
    ",
    );
    let before = m.to_string();
    assert_eq!(eval_constant(&value(&m, "total")), Some(Literal::Int(9)));
    assert_eq!(eval_constant(&value(&m, "n")), Some(Literal::Int(1)));
    let json = serde_json::to_string(&SerdeModel::from(m)).unwrap();
    let m = serde_json::from_str::<SerdeModel>(&json)
        .unwrap()
        .initialise(Default::default())
        .unwrap();
    assert_eq!(m.to_string(), before);
    assert_eq!(eval_constant(&value(&m, "n")), Some(Literal::Int(1)));
    assert_eq!(eval_constant(&value(&m, "z")), Some(Literal::Int(5)));
    assert_eq!(eval_constant(&value(&m, "total")), Some(Literal::Int(9)));
    assert_eq!(
        m.symbols()
            .lookup(&Name::user("y"))
            .unwrap()
            .domain()
            .unwrap()
            .resolve()
            .unwrap()
            .length()
            .unwrap(),
        3
    );
}
