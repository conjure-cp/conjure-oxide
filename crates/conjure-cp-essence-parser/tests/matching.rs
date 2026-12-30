use conjure_cp_core::ast::{Literal, Model, Name, SerdeModel, eval_constant, eval_solution};
use conjure_cp_essence_parser::parse_essence;

fn value(model: &Model, name: &str) -> Option<Literal> {
    let decl = model.symbols().lookup(&Name::user(name)).unwrap();
    eval_constant(&decl.as_value_letting().unwrap())
}

fn evaluate(expr: &str) -> Option<Literal> {
    evaluate_in("", expr)
}

fn evaluate_in(declarations: &str, expr: &str) -> Option<Literal> {
    let (model, _) = parse_essence(&format!("{declarations}\nletting result be {expr}"))
        .unwrap_or_else(|e| panic!("{expr}\n{e}"));
    value(&model, "result")
}

/// Bindings must survive both the text and the JSON round trip.
fn check_round_trip(source: &str, values: &[(&str, i32)]) {
    let (model, _) = parse_essence(source).unwrap();
    let pretty = model.to_string();
    let (reparsed, _) = parse_essence(&pretty).unwrap_or_else(|e| panic!("{pretty}\n{e}"));
    let encoded = serde_json::to_string(&SerdeModel::from(model.clone())).unwrap();
    let decoded = serde_json::from_str::<SerdeModel>(&encoded)
        .unwrap()
        .initialise(Default::default())
        .unwrap();
    assert_eq!(decoded.to_string(), pretty, "deserialised model");
    for (stage, m) in [
        ("parsed", model),
        ("reparsed", reparsed),
        ("deserialised", decoded),
    ] {
        for &(name, expected) in values {
            assert_eq!(
                value(&m, name),
                Some(expected.into()),
                "{name} in {stage} model\n{pretty}"
            );
        }
    }
}

const PATTERN_DOMAINS: &str = "
letting Row be domain record {a : int, b : int}
letting Choice be domain variant {A : int, B}
letting OptionalPair be domain variant {Some : tuple(int,int), None}
letting Item be domain record {weight : int}
";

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
        let expr = format!("match {subject} {{ {pattern} --> 1, _ --> 0 }}");
        assert_eq!(
            evaluate_in(PATTERN_DOMAINS, &expr),
            Some(1.into()),
            "{expr}"
        );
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
        let expr = format!("match {subject} {{ {pattern} --> {body}, _ --> -1 }}");
        assert_eq!(
            evaluate_in(PATTERN_DOMAINS, &expr),
            Some(answer.into()),
            "{expr}"
        );
    }
}

#[test]
fn literal_equality_is_local_to_each_closed_subpattern() {
    for (pattern, result) in [("({2,1},x)", 7), ("({2,_},x)", 0), ("({1,_},x)", 7)] {
        let expr = format!("match ({{1,2}},7) {{ {pattern} --> x, _ --> 0 }}");
        assert_eq!(evaluate(&expr), Some(result.into()), "{expr}");
    }
}

#[test]
fn guards_and_bindings_are_local_to_each_arm() {
    let source = r#"
letting Maybe be domain variant {Some : int, None}
letting Boxed be domain variant {Wrap : Maybe, Empty}
letting Status be domain variant {Ready}
letting x be 100
letting cost(t) be match t {
    Some(x) where x = 1 --> 10,
    Some(x) where x = 2 --> x + 1,
    _ --> x
}
letting a be cost(variant { Some = 2 })
letting b be cost(variant { Some = 5 })
letting c be match variant { Wrap = variant { None } } { Wrap(None(_)) --> 6 }
letting d be match variant { Some = 2 } { Some(None) --> None }
letting Colour be new type enum { Red, Blue }
letting e be match Blue { Red --> 1, Blue --> 2 }
letting f be match variant { Ready } { variant { Ready } --> 7 }
"#;
    check_round_trip(
        source,
        &[("a", 3), ("b", 100), ("c", 6), ("d", 2), ("e", 2), ("f", 7)],
    );
}

#[test]
fn a_pattern_shadows_an_outer_name_in_the_editor_as_well() {
    let source = "letting x be 8\nletting y be match (1,2) { (x,_) where x=1 --> x, _ --> x }";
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
fn constructor_types_and_spellings_survive_a_round_trip() {
    check_round_trip(
        r#"
        letting Maybe be domain variant { Some : int, None }
        letting a be Some(42)
        letting b be variant { None }
        letting unbox(x) be match x { Some(n) --> n, None --> 0 }
        letting direct be unbox(a)
        letting empty be unbox(b)
        letting nest be match [a,b] { [Some(x),_] --> x, _ --> 0 }
        "#,
        &[("direct", 42), ("empty", 0), ("nest", 42)],
    );
}

#[test]
fn record_fields_and_variant_alternatives_link_to_their_declarations() {
    let source = r#"
        letting Maybe be domain variant { Some : int, None }
        letting Row be domain record { value : Maybe, key : int }
        letting row be record { key = 1, value = Some(42) }
        letting other be record { value = variant { None }, key = 2 }
    "#;
    let (_, map) = parse_essence(source).unwrap();
    for name in ["key", "value", "Some", "None"] {
        let mut sites = source.match_indices(name).map(|(at, _)| at);
        let declaration = sites.next().unwrap();
        for use_site in sites {
            let link = map.hover_info_at_byte(use_site).unwrap().decl_span.unwrap();
            assert_eq!(map.spans[link as usize].start_byte, declaration, "{name}");
        }
    }
}

#[test]
fn an_index_domain_can_use_an_enclosing_parameter() {
    check_round_trip(
        r#"
        letting Worker be domain variant { Left : int(1..2), Right : int(1..3) }
        letting Task be domain variant { None, Some : Worker }
        find t : Task
        letting f(n,m) be match m { [a,b; int(n..n+1)] --> a+b, _ --> 0 }
        letting m be [1,2; int(0..1)]
        letting yes be f(0,m)
        letting no be f(1,m)
        letting g(n,m) be match m { [1,2] --> 12, [1,2; int(n..n+1)] --> 99, _ --> 0 }
        letting labelled be g(0,m)
        letting take(n,ms) be sum [x,y; int(n..)] in ms . 10*x+y
        letting v be take(0,[m])
        letting w be take(1,[m])
    "#,
        &[("yes", 3), ("no", 0), ("labelled", 99), ("v", 12), ("w", 0)],
    );
    assert_eq!(
        evaluate("match [1,2; int(0..1)] { [1,x; int(0..)] --> x, _ --> 0 }"),
        Some(2.into())
    );
}

#[test]
fn a_slice_bound_can_refer_to_a_pattern_binding() {
    check_round_trip(
        r#"
letting m be [1,2,3]
letting suffix(t) be match t { (x,_) --> sum(m[x..]) }
letting a be suffix((2,0))
letting b be sum([sum(m[x..y]) | (x,y) <- [(1,2),(2,3)]])
letting Choice be domain variant { A : int, B }
letting c be sum A(x) in [variant { A = 2 },variant { B }] . sum(m[x..])
"#,
        &[("a", 5), ("b", 8), ("c", 5)],
    );
}

#[test]
fn match_is_still_a_name_when_there_are_no_arms() {
    let (model, _) = parse_essence(
        "letting match(x) be x+1\nletting answer be match match(1) { 2 --> match(2), _ --> 0 }",
    )
    .unwrap();
    assert_eq!(value(&model, "answer"), Some(3.into()));
    assert_eq!(evaluate("sum match : int(1..2) . match"), Some(3.into()));
    assert_eq!(evaluate("sum([match | match <- [1,2]])"), Some(3.into()));
    let source = "letting match be {1,2}\nsuch that forAll i in match . i<=2";
    let (model, _) = parse_essence(source).unwrap();
    parse_essence(&model.to_string()).unwrap();
}

#[test]
fn if_extends_to_the_right_and_implication_works_on_both_sides_of_an_arm() {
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
        evaluate("match 2 { _ where if true then false else true --> 1, _ --> 2 }"),
        Some(2.into())
    );
    assert_eq!(
        evaluate(
            "match 2 { _ where if false then false else if true then true else false --> 1, _ --> 2 }"
        ),
        Some(1.into())
    );
    assert_eq!(
        evaluate("match 2 { 1 --> sequence(4), _ --> sequence(7) }(1)"),
        Some(7.into())
    );
    assert_eq!(
        evaluate("match 2 { _ where true -> false --> false, _ --> false -> false }"),
        Some(true.into())
    );
    assert_eq!(
        evaluate("match 2 { _ where true --> false -> false, _ --> false }"),
        Some(true.into())
    );
}

#[test]
fn arms_use_the_mapping_arrow() {
    for source in [
        "letting x be match 1 { 1 -> 2 }",
        "letting x be match 1 { 1 where true -> 2 }",
        "letting x be match 1 { 1 where true -> false -> 2, _ --> 0 }",
        "letting x be match 1 { 1 --> 2, _ -> 0 }",
        "letting f(t) be match t { Assigned(w) -> w, _ -> 0 }",
        "letting f(t) be match t { Assigned(w) -> w, _ --> 0 }",
        "letting x be match (1,2) { (a,b) -> a+b, _ --> 0 }",
        "letting y be match function(1 --> 2) { function(1 --> x) -> x }",
        "letting y be match function(1 --> 2) { function(1 --> x) -> x, _ --> 0 }",
    ] {
        let err = parse_essence(source)
            .err()
            .expect("expected an arrow error");
        assert!(
            err.to_string().contains("is implication"),
            "{source}\n{err}"
        );
    }
    for source in [
        "letting x be match 1 { 1 where true -> false --> , _ --> 0 }",
        "letting x be match 1 { 1 --> true ->, _ --> false }",
        "letting x be match 1 { _ --> true -> }",
    ] {
        let missing = parse_essence(source)
            .err()
            .expect("expected a missing result");
        assert!(!missing.to_string().contains("is implication"), "{source}");
    }
    assert_eq!(
        evaluate("match function(1 --> 2) { function(k --> v) --> k+v }"),
        Some(3.into())
    );
    assert_eq!(
        evaluate("match 1 { _ where false -> false --> 1, _ --> 2 }"),
        Some(1.into())
    );
}

#[test]
fn selected_body_is_final_and_undefined_subject_never_matches() {
    for expr in [
        "match 1 { 1 --> 1/0, _ --> 9 }",
        "match 1 { 2 --> 9 }",
        "match 1 { _ where false --> 9 }",
        "match 1/0 { _ --> 9 }",
        "if false then 9 else 1/0",
    ] {
        assert_eq!(
            evaluate(&format!("catchUndefined({expr}, 42)")),
            Some(42.into()),
            "{expr}"
        );
    }
    assert_eq!(evaluate("match 1 { 1 --> 9, _ --> 1/0 }"), Some(9.into()));
    assert_eq!(evaluate("!(match 1 { 2 --> 5 } = 5)"), Some(true.into()));
}

#[test]
fn coverage_is_pairwise_and_ignores_earlier_guarded_arms() {
    for expr in [
        "match true { true --> 1, false --> 2, _ --> 3 }",
        "match true { true where true --> 1, true --> 2 }",
        "match true { true where false --> 2, true --> 1 }",
    ] {
        assert_eq!(evaluate(expr), Some(1.into()), "{expr}");
    }
}

#[test]
fn rejects_incompatible_applications_and_covered_arms() {
    for (source, issue) in [
        ("letting z be match 1 { _ --> 1, 1 --> 2 }", "covered"),
        (
            "letting z be match 1 { 1 --> 10, 1 --> 20, _ --> 0 }",
            "covered",
        ),
        (
            "letting z be match [1,2] { [x,y] --> x, [a,b; int(0..1)] --> b }",
            "covered",
        ),
        (
            "letting Choice be domain variant { None }\nletting z be match variant { None } { None --> 1, None(_) --> 2 }",
            "covered",
        ),
        (
            "letting z be match partition({1,2},{3}) { partition({x},{2,1}) --> x, partition({y},{1,2}) --> 0 }",
            "covered",
        ),
        (
            "find t : variant { A : int(1..2), B }\nsuch that match t { A(x) --> true, A(1) --> false }",
            "covered",
        ),
        (
            "letting Choice be domain variant { Good : int }\nletting f(t) be match t { Bad(x) --> x }\nletting z be f(variant { Good = 1 })",
            "Bad",
        ),
        (
            "letting f(t) be match t { (x,_) --> x + 1 }\nletting z be f((false,1))",
            "bool",
        ),
    ] {
        let err = parse_essence(source)
            .err()
            .unwrap_or_else(|| panic!("accepted {source}"));
        assert!(err.to_string().contains(issue), "{source}\n{err}");
    }
}

#[test]
fn generator_patterns_use_the_same_order_and_equality_as_arms() {
    for (subject, pattern, body, expected) in [
        ("-1", "-1", "1", 1),
        ("true", "true", "1", 1),
        ("(2,1)", "(x,y)", "10*x+y", 21),
        ("{2,1}", "{x,y}", "10*x+y", 12),
        ("{1,2}", "{2,x}", "x", 0),
        ("{1,2}", "{2,1}", "1", 1),
        ("({1,2},7)", "({2,1},x)", "x", 7),
        ("mset(3,2,2)", "mset(x,y,_)", "10*x+y", 22),
        ("[3,1; int(0..1)]", "[x,y]", "10*x+y", 31),
        ("[3,1; int(0..1)]", "[x,y; int(1..)]", "10*x+y", 0),
        ("sequence(3,2)", "sequence(x,y)", "10*x+y", 32),
        ("record {a=1,b=2}", "record {b=x,a=y}", "10*x+y", 21),
        (
            "function(2-->5,1-->3)",
            "function(x-->_,_-->y)",
            "10*x+y",
            15,
        ),
        (
            "relation((3,1),(1,9))",
            "relation((x,_),(_,y))",
            "10*x+y",
            11,
        ),
        ("partition({1,3},{2})", "partition({x},{_,y})", "10*x+y", 23),
        ("permutation((3,2,1))", "permutation((x,y,_))", "10*x+y", 13),
        ("variant { Some = (3,5) }", "Some((x,y))", "10*x+y", 35),
    ] {
        for expr in [
            format!("sum([{body} | {pattern} <- [{subject}]])"),
            format!("sum {pattern} in [{subject}] . {body}"),
        ] {
            assert_eq!(
                evaluate_in(PATTERN_DOMAINS, &expr),
                Some(expected.into()),
                "{expr}"
            );
        }
    }
}

#[test]
fn failed_patterns_skip_the_body_including_in_a_universal_quantifier() {
    for (expr, expected) in [
        ("forAll (1,y) in [(0,0),(2,0)] . 10/y = 1", true),
        ("exists (1,y) in [(0,0),(2,0)] . 10/y = 1", false),
        ("forAll (1,y) in [(0,0),(1,2)] . 10/y = 5", true),
        ("exists (1,y) in [(0,0),(1,2)], y > 1 . 10/y = 5", true),
        ("exists (1,y) in [(0,0),(1,2)], y > 2 . true", false),
        ("forAll {a,b} : set of int(1..3) . a < b", true),
        ("exists {3,b} : set of int(1..3) . true", false),
        ("exists 1 : int(1..2) . true", true),
    ] {
        // The constant folder deliberately defers existential generators.
        let (model, _) = parse_essence(&format!("letting result be {expr}")).unwrap();
        let decl = model.symbols().lookup(&Name::user("result")).unwrap();
        assert_eq!(
            eval_solution(&decl.as_value_letting().unwrap()),
            Some(expected.into()),
            "{expr}"
        );
    }
    for (expr, expected) in [
        ("sum (1,y) in [(0,0),(2,0)] . 10/y", 0),
        ("sum -1 : int(-2..1) . 1", 1),
        ("sum([1 | -1 : int(-2..1)])", 1),
        ("sum([y | (-1,y) <- [(-1,2),(1,3)]])", 2),
        ("sum([-y | (-1,y) <- [(-1,2),(1,3)], -y < 0])", -2),
        ("catchUndefined(sum (1,y) in [(0,0),(1,0)] . 10/y, 5)", 5),
        ("catchUndefined(min (1,y) in [(0,0)] . y, 4)", 4),
        ("catchUndefined(max (1,y) in [(0,0)] . y, 4)", 4),
        ("min (1,y) in [(0,0),(1,3),(1,2)] . y", 2),
        ("max (1,y) in [(0,9),(1,3),(1,2)] . y", 3),
        ("sum {a,b} : set of int(1..3) . 10*a+b", 48),
        ("sum (k,v) in function(1 --> 2, 3 --> 4) . k*v", 14),
        ("sum (i,2) in sequence(2,3,2) . i", 4),
        ("sum {x,y} in partition({1},{2,3}) . 10*x+y", 23),
        ("sum (_,x) in relation((1,3),(2,4)) . x", 7),
    ] {
        assert_eq!(evaluate(expr), Some(expected.into()), "{expr}");
    }
}

#[test]
fn generator_bindings_are_scoped_and_survive_specialisation() {
    let source = r#"
letting x be 100
letting Task be domain variant { Assigned : int, Unassigned }
letting tasks be [variant { Assigned = 2 }, variant { Unassigned }, variant { Assigned = 3 }]
letting cost(ts) be sum Assigned(w) in ts . w
letting a be cost(tasks)
letting b be sum([i | Assigned(x) <- tasks, i : int(1..x)])
letting c be sum([match true { true --> x } | Assigned(x) <- tasks]) + x
letting d be sum([x | {x,_} <- [{1,2},{2},{4,3}], x > 1])
letting e be sum([1 | Unassigned <- tasks])
letting f be sum([1 | variant { Unassigned } <- tasks])
letting g be sum([x | Assigned(x) <- tasks, letting n be x, (x,_) <- [(n,n)]])
letting h be sum([x | Assigned(w) <- tasks, x <- [w,w+1]])
letting Colour be new type enum { Red, Blue }
letting i be sum Red in [Red,Blue,Red] . 1
letting j be sum (1,x) in [(1,3),(2,2)] . x
letting k be sum Assigned(a),Assigned(b) in tasks . a*b
letting idle(ts) be sum variant { Unassigned } in ts . 1
letting l be idle(tasks)
letting count(ts :: matrix indexed by [int] of Task) be sum Unassigned in ts . 1
letting m be count(tasks)
"#;
    check_round_trip(
        source,
        &[
            ("a", 5),
            ("b", 9),
            ("c", 105),
            ("d", 3),
            ("e", 1),
            ("f", 1),
            ("g", 5),
            ("h", 12),
            ("i", 2),
            ("j", 3),
            ("k", 25),
            ("l", 1),
            ("m", 1),
        ],
    );
}

#[test]
fn a_later_qualifier_can_shadow_a_field_or_introduce_one() {
    check_round_trip(
        r#"
letting a be sum([k | v : variant { k : bool, none }, k : int(1..2)])
letting b be sum([k | v : record { k : bool }, letting k be 4])
letting c be sum([k | v : variant { k : bool, none }, (k,_) <- [(5,6)]])
letting f(k) be sum([n | v : variant { k : int(1..2), none }, k(n) <- [k(2)]])
letting d be f(1)
letting g(n) be sum([x+y | k : int(1..2), v : variant { k : int(1..2), none }, k(x), k(y) <- [k(n)]])
letting e be g(1)
letting h(n) be sum([k | v : variant { k : int(1..2), none }, k <- [n]])
letting i be h(3)
"#,
        &[("a", 9), ("b", 8), ("c", 15), ("d", 6), ("e", 12), ("i", 9)],
    );
    for source in [
        "letting result be [k | k : variant {k : int(1..2), none}]",
        "letting result be [k | k : record {k : bool}]",
        "letting result be [k | k,k : int(1..2)]",
    ] {
        let error = parse_essence(source).unwrap_err().to_string();
        assert!(
            error.contains("already declared in this generator"),
            "{error}"
        );
    }
}

#[test]
fn later_qualifiers_can_use_pattern_bindings_after_a_round_trip() {
    check_round_trip(
        r#"
letting xs be [{1,2},{2},{3,4}]
letting a be sum([z | {x,_} <- xs, z <- [x]])
letting b be sum([z | {x,_} <- xs, z : int(1..x)])
letting c be sum([1 | {x,_} <- xs, x > 1])
letting d be sum([z | {x,_} <- xs, letting z be x+1])
letting e be sum([sum([x+y | y : int(1..2)]) | {x,_} <- xs])
letting f be sum([1 | {x,_} <- xs, match x { 1 --> true, _ --> false }])
letting g be sum([sum([x+y | y : int(1..2)]) | x <- [1,2], (x,_) <- [(x+1,0)]])
letting h be sum([match x { 2 --> x, _ --> 0 } | x <- [1,2], (x,_) <- [(x+1,0)]])
letting k be sum([i | i : int(1..sum([x | {x,_} <- xs]))])
find t : int(1..sum([x | {x,_} <- xs]))
"#,
        &[
            ("a", 4),
            ("b", 7),
            ("c", 1),
            ("d", 6),
            ("e", 14),
            ("f", 1),
            ("g", 16),
            ("h", 2),
            ("k", 10),
        ],
    );
}

#[test]
fn an_arm_in_a_generator_source_has_its_own_scope() {
    check_round_trip(
        r#"
letting Choice be domain variant { A : int }
letting t be variant { A = 2 }
letting x be 10
letting a be sum([x | (1,x) <- (match t { A(x) --> [(1,x),(2,x)] })])
letting b be sum([w | i : int(0..1), (1,w) <- (if i=0 then [(1,x)] else [(1,2/i)])])
letting c be sum([w | i : int(1..2), (1,w) <- (match t { A(x) --> [(1,i),(2,x)] })])
"#,
        &[("a", 2), ("b", 12), ("c", 3), ("x", 10)],
    );
}

#[test]
fn rejects_bad_patterns_in_generators_and_quantifiers() {
    for (source, issue) in [
        ("letting a be [x | (x,x) <- [(1,2)]]", "Repeated binding"),
        ("such that exists (x,y) in [1,2] . x = y", "expects"),
        ("letting a be sum {x,y} in [true] . x+y", "expects"),
        (
            "letting Task be domain variant { Assigned : int }\nletting a be [w | Missing(w) <- [variant { Assigned = 2 }]]",
            "Missing",
        ),
        ("letting a be [x | (x+1,_) <- [(1,2)]]", "pattern"),
        ("letting a be [1 | [x; int(1..2)] <- [[2]]]", "index domain"),
        (
            "letting Choice be domain variant { Good : int }\nletting f(ts) be sum Bad(x) in ts . x\nletting a be f([variant { Good = 1 }])",
            "Bad",
        ),
        (
            "letting f(ts) be sum (x,_) in ts . x+1\nletting a be f([(false,1)])",
            "bool",
        ),
    ] {
        let err = parse_essence(source)
            .err()
            .unwrap_or_else(|| panic!("accepted {source}"));
        assert!(err.to_string().contains(issue), "{source}\n{err}");
    }
}

#[test]
fn a_generator_pattern_shadows_outer_editor_links_only_in_its_scope() {
    let source = "letting Choice be domain variant { A : int }\nletting w be 8\nletting a be [w | A(w) <- [variant { A=2 }], w=2]\nletting b be w";
    let (_, map) = parse_essence(source).unwrap();
    let uses = source
        .match_indices('w')
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let declaration = |i: usize| {
        let link = map.hover_info_at_byte(uses[i]).unwrap().decl_span.unwrap();
        map.spans[link as usize].start_byte
    };
    assert_eq!(declaration(1), uses[2]);
    assert_eq!(declaration(3), uses[2]);
    assert_eq!(declaration(4), uses[0]);
}

#[test]
fn patterns_inside_tuples_bind_only_the_matching_rows() {
    for (expr, n) in [
        (
            "sum([x+y | ({x,y},true) <- [({2,1},true),({3},true),({4,5},false)]])",
            3,
        ),
        (
            "sum([x | (1,A(x)) <- [(1,variant {A=2}),(2,variant {A=3}),(1,variant {B})]])",
            2,
        ),
        (
            "sum([w | (i,A(w)) <- sequence(variant {A=2},variant {B}), i=1])",
            2,
        ),
        (
            "sum([x | (record {weight=x},_) <- [(record {weight=4},0)]])",
            4,
        ),
        ("sum([x+y | (x,1),(y,2) <- [(1,1),(2,2),(3,3)]])", 3),
        (
            "sum([x | ([x; int(0..)],true) <- [([3; int(0..0)],true)]])",
            3,
        ),
    ] {
        assert_eq!(evaluate_in(PATTERN_DOMAINS, expr), Some(n.into()), "{expr}");
    }
}

#[test]
fn grouped_patterns_and_predicates_before_generators() {
    let source = r#"
letting Choice be domain variant { A : int, B }
letting tasks be [variant { A = 1 }, variant { B }, variant { A = 2 }]
letting eligible(i) be i = 1
letting f(xs) be sum([x+y | A(x), A(y) <- xs])
letting g(xs) be sum([x | i : int(1..2), eligible(i), A(x) <- xs])
letting a be f(tasks)
letting b be g(tasks)
letting c be sum([x | A(x) <- tasks, eligible(x), y : int(1..2)])
letting d be sum([x | A(x) <- tasks, false, y : int(1..2)])
letting e be sum([x+y | {_,x},{_,y} <- [{1,2},{3},{2,4}]])
letting h be sum A(x) in tasks, eligible(x) . x
"#;
    let (m, _) = parse_essence(source).unwrap();
    for (name, expected) in [("a", 12), ("b", 3), ("c", 2), ("d", 0), ("e", 24), ("h", 1)] {
        assert_eq!(value(&m, name), Some(expected.into()), "{name} in {m}");
    }
}

#[test]
fn conditional_rows_must_agree_on_their_indices() {
    use conjure_cp_core::instantiate::validate_instantiation_conditions;
    for row in [
        "if !b then [1,2; int(0..1)] else [1,2]",
        "if c then [1,2; int(0..1)] else [1,2]",
        "if b then [1,2; int(1..2)] else [1,2]",
        "if b then [1,2,3; int(0..2)] else [1,2]",
    ] {
        let source = format!(
            "find b,c : bool
             letting first be match b {{ true --> [1,2; int(0..1)], _ --> [1,2] }}
             letting entries be [x | [x,_] <- [first, {row}]]"
        );
        let (mut model, _) = parse_essence(&source).unwrap();
        let error = validate_instantiation_conditions(&mut model).unwrap_err();
        assert!(
            error.to_string().contains("common index domains"),
            "{source}\n{error}"
        );
    }
}
