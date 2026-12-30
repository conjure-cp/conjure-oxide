use conjure_cp_core::ast::{Literal, Model, Name, SerdeModel, eval_constant};
use conjure_cp_essence_parser::parse_essence;

fn value(model: &Model, name: &str) -> Option<Literal> {
    let decl = model.symbols().lookup(&Name::user(name)).unwrap();
    eval_constant(&decl.as_value_letting().unwrap())
}

fn evaluate(expr: &str) -> Option<Literal> {
    let (model, _) = parse_essence(&format!("letting result be {expr}"))
        .unwrap_or_else(|e| panic!("{expr}\n{e}"));
    value(&model, "result")
}

#[test]
fn closed_literals_use_essence_equality() {
    for (subject, pattern) in [
        ("-1", "-1"),
        ("false", "false"),
        ("(1, true)", "(1, true)"),
        ("{1,2}", "{2,1}"),
        ("mset(1,1,2)", "mset(2,1,1)"),
        ("function(1-->4, 2-->5)", "function(2-->5, 1-->4)"),
        ("record {a=1,b=2}", "record {b=2,a=1}"),
        ("relation((2,3),(1,2))", "relation((1,2),(2,3))"),
        ("partition({1,2},{3})", "partition({3},{2,1})"),
        ("permutation((2,3,1))", "permutation((1,2,3))"),
        ("variant { A = 2 }", "A(2)"),
        ("[1,2; int(0..1)]", "[1,2; int(0..1)]"),
        ("sequence(3,2)", "sequence(3,2)"),
    ] {
        let expr = format!("match {subject} {{ {pattern} -> 1, _ -> 0 }}");
        assert_eq!(evaluate(&expr), Some(1.into()), "{expr}");
    }
}

#[test]
fn bindings_follow_the_order_of_the_subject() {
    for (subject, pattern, answer) in [
        ("(2,1)", "(x,y)", 21),
        ("{2,1}", "{x,y}", 12),
        ("{1,2}", "{2,x}", -1),
        ("mset(3,2,2)", "mset(x,y,_)", 22),
        ("[3,1; int(0..1)]", "[x,y]", 31),
        ("[3,1; int(0..1)]", "[x,y; int(1..)]", -1),
        ("sequence(3,2)", "sequence(x,y)", 32),
        ("record {a=1,b=2}", "record {b=x,a=y}", 21),
        ("function(2-->5,1-->3)", "function(x-->_,_-->y)", 15),
        ("relation((3,1),(1,9))", "relation((x,_),(_,y))", 11),
        ("partition({1,3},{2})", "partition({x},{_,y})", 23),
        ("permutation((3,2,1))", "permutation((x,y,_))", 13),
        ("{(2,1),(1,2)}", "{(x,_),(_,y)}", 11),
        ("variant { Some = (3,5) }", "Some((x,y))", 35),
    ] {
        let body = if pattern == "{2,x}" { "x" } else { "10*x+y" };
        let expr = format!("match {subject} {{ {pattern} -> {body}, _ -> -1 }}");
        assert_eq!(evaluate(&expr), Some(answer.into()), "{expr}");
    }
}

#[test]
fn literal_equality_is_local_to_each_closed_subpattern() {
    for (pattern, result) in [("({2,1},x)", 7), ("({2,_},x)", 0), ("({1,_},x)", 7)] {
        let expr = format!("match ({{1,2}},7) {{ {pattern} -> x, _ -> 0 }}");
        assert_eq!(evaluate(&expr), Some(result.into()), "{expr}");
    }
}

#[test]
fn guards_and_bindings_are_local_to_each_arm() {
    let source = r#"
letting x be 100
letting cost(t) be match t {
    Some(x) where x = 1 -> 10,
    Some(x) where x = 2 -> x + 1,
    _ -> x
}
letting a be cost(variant { Some = 2 })
letting b be cost(variant { Some = 5 })
letting c be match variant { Some = variant { None } } { Some(None(_)) -> 6 }
letting d be match variant { Some = 2 } { Some(None) -> None }
letting Colour be new type enum { Red, Blue }
letting e be match Blue { Red -> 1, Blue -> 2 }
letting f be match variant { Red } { variant { Red } -> 7 }
"#;
    let (model, _) = parse_essence(source).unwrap();
    let pretty = model.to_string();
    let (reparsed, _) = parse_essence(&pretty).unwrap();
    let encoded = serde_json::to_string(&SerdeModel::from(model.clone())).unwrap();
    let decoded = serde_json::from_str::<SerdeModel>(&encoded)
        .unwrap()
        .initialise(Default::default())
        .unwrap();
    for m in [model, reparsed, decoded] {
        for (name, expected) in [("a", 3), ("b", 100), ("c", 6), ("d", 2), ("e", 2), ("f", 7)] {
            assert_eq!(value(&m, name), Some(expected.into()), "{name} in {pretty}");
        }
    }
}

#[test]
fn a_pattern_shadows_an_outer_name_in_the_editor_as_well() {
    let source = "letting x be 8\nletting y be match (1,2) { (x,_) where x=1 -> x, _ -> x }";
    let (_, map) = parse_essence(source).unwrap();
    let uses = source
        .match_indices('x')
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    let declaration = |i: usize| {
        let link = map.hover_info_at_byte(uses[i]).unwrap().decl_span.unwrap();
        map.spans[link as usize].start_byte
    };
    assert_eq!(declaration(2), uses[1]);
    assert_eq!(declaration(3), uses[1]);
    assert_eq!(declaration(4), uses[0]);
}

#[test]
fn an_index_domain_can_use_an_enclosing_parameter() {
    let (model, _) = parse_essence(
        r#"
        letting f(n,m) be match m { [a,b; int(n..n+1)] -> a+b, _ -> 0 }
        letting m be [1,2; int(0..1)]
        letting yes be f(0,m)
        letting no be f(1,m)
        letting g(n,m) be match m { [1,2] -> 12, [1,2; int(n..n+1)] -> 99, _ -> 0 }
        letting labelled be g(0,m)
    "#,
    )
    .unwrap();
    assert_eq!(value(&model, "yes"), Some(3.into()));
    assert_eq!(value(&model, "no"), Some(0.into()));
    assert_eq!(value(&model, "labelled"), Some(99.into()));
    assert_eq!(
        evaluate("match [1,2; int(0..1)] { [1,x; int(0..)] -> x, _ -> 0 }"),
        Some(2.into())
    );
}

#[test]
fn match_is_still_a_name_when_there_are_no_arms() {
    let (model, _) = parse_essence(
        "letting match(x) be x+1\nletting answer be match match(1) { 2 -> match(2), _ -> 0 }",
    )
    .unwrap();
    assert_eq!(value(&model, "answer"), Some(3.into()));
    let source = "letting match be {1,2}\nsuch that forAll i in match . i<=2";
    let (model, _) = parse_essence(source).unwrap();
    parse_essence(&model.to_string()).unwrap();
}

#[test]
fn if_extends_to_the_right_and_guards_end_at_the_first_arrow() {
    for (expr, n) in [
        ("if true then 20 else 10 + 2", 20),
        ("(if true then 20 else 10) + 2", 22),
        ("if false then 1 else if false then 2 else 3", 3),
        ("if true then if false then 1 else 2 else 3", 2),
        ("if true then 5 else 1/0", 5),
        ("if false then 1/0 else 8", 8),
    ] {
        assert_eq!(evaluate(expr), Some(n.into()), "{expr}");
    }
    assert_eq!(
        evaluate("match 2 { _ where if true then false else true -> 1, _ -> 2 }"),
        Some(2.into())
    );
    assert_eq!(
        evaluate(
            "match 2 { _ where if false then false else if true then true else false -> 1, _ -> 2 }"
        ),
        Some(1.into())
    );
    assert_eq!(
        evaluate("match 2 { 1 -> sequence(4), _ -> sequence(7) }(1)"),
        Some(7.into())
    );
    assert_eq!(
        evaluate("match 2 { _ where (true -> false) -> false, _ -> false -> false }"),
        Some(true.into())
    );
    assert_eq!(
        evaluate("match 2 { _ where true -> false -> false, _ -> false }"),
        Some(true.into())
    );
}

#[test]
fn selected_body_is_final_and_undefined_subject_never_matches() {
    for expr in [
        "match 1 { 1 -> 1/0, _ -> 9 }",
        "match 1 { 2 -> 9 }",
        "match 1 { _ where false -> 9 }",
        "match 1/0 { _ -> 9 }",
        "if false then 9 else 1/0",
    ] {
        assert_eq!(
            evaluate(&format!("catchUndefined({expr}, 42)")),
            Some(42.into()),
            "{expr}"
        );
    }
    assert_eq!(evaluate("match 1 { 1 -> 9, _ -> 1/0 }"), Some(9.into()));
    assert_eq!(evaluate("!(match 1 { 2 -> 5 } = 5)"), Some(true.into()));
}

#[test]
fn rejects_incompatible_applications_and_covered_arms() {
    for (source, issue) in [
        ("letting z be match 1 { _ -> 1, 1 -> 2 }", "covered"),
        (
            "letting z be match [1,2] { [x,y] -> x, [a,b; int(0..1)] -> b }",
            "covered",
        ),
        (
            "letting z be match variant { None } { None -> 1, None(_) -> 2 }",
            "covered",
        ),
        (
            "letting z be match partition({1,2},{3}) { partition({x},{2,1}) -> x, partition({y},{1,2}) -> 0 }",
            "covered",
        ),
        (
            "find t : variant { A : int(1..2), B }\nsuch that match t { A(x) -> true, A(1) -> false }",
            "covered",
        ),
        (
            "letting f(t) be match t { Bad(x) -> x }\nletting z be f(variant { Good = 1 })",
            "Bad",
        ),
        (
            "letting f(t) be match t { (x,_) -> x + 1 }\nletting z be f((false,1))",
            "bool",
        ),
    ] {
        let err = parse_essence(source)
            .err()
            .unwrap_or_else(|| panic!("accepted {source}"));
        assert!(err.to_string().contains(issue), "{source}\n{err}");
    }
}
