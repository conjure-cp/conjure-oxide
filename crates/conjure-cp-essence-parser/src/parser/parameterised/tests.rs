use crate::parse_essence;
use conjure_cp_core::ast::{
    DeclarationPtr, Expression as E, LettingArgument as Arg, Literal, Model, Name, ReturnType,
    SerdeModel, Typeable, UnresolvedDomain as D, eval_constant,
};
use std::fmt::Write as _;

fn parse(source: &str) -> Model {
    parse_essence(source)
        .unwrap_or_else(|err| conjure_cp_core::bug!("{err}"))
        .0
}

fn declaration(model: &Model, name: &str) -> DeclarationPtr {
    model.symbols().lookup(&Name::user(name)).unwrap()
}

fn value(model: &Model, name: &str) -> E {
    declaration(model, name).as_value_letting().unwrap().clone()
}

#[test]
fn parsing_and_printing_preserve_definitions_and_named_calls() {
    let source = "
        letting same(x,y) be x = y
        letting both(a,b,c,d) be same(a,b) /\\ same(c,d)
        letting ok be both(1,1,d be true,c be false)
        such that ok
    ";
    let m = parse(source);
    let def = declaration(&m, "both").as_parameterised_letting().unwrap();
    let Arg::Value(body) = &def.body else {
        conjure_cp_core::bug!("expected a value for the body of both")
    };
    assert!(body.any_expression(|e| matches!(e, E::LettingApplication(..))));
    let E::LettingApplication(_, call) = value(&m, "ok") else {
        conjure_cp_core::bug!("expected a call to both")
    };
    assert_eq!(call.named, [3, 2]);
    assert_eq!(call.result_type, ReturnType::Bool);
    assert_eq!(call.function.ptr(), &declaration(&m, "both"));
    let printed = m.to_string();
    assert!(printed.contains("both(1, 1, d be true, c be false)"));
    assert_eq!(parse(&printed).to_string(), printed);
    assert_eq!(
        eval_constant(&m.constraints()[0]),
        Some(Literal::Bool(false))
    );
    assert_eq!(m.to_string(), printed);
}

#[test]
fn resolving_a_head_leaves_nested_calls_and_unused_arguments_alone() {
    // Expanding this tree at parse time, when inferring the ordinary
    // letting's domain or when printing would require over 2^40 leaves.
    let mut source = String::from("letting first(x,y) be x\nletting f0(x) be x\n");
    for i in 0..40 {
        writeln!(source, "letting f{}(x) be f{i}(x) + f{i}(x)", i + 1).unwrap();
    }
    source.push_str(
        "letting huge be f40(1)\nletting result be first(7, f40(1))\nsuch that huge = result",
    );
    let m = parse(&source);
    assert!(m.to_string().contains("letting huge be f40(1)"));
    let E::Eq(_, left, _) = &m.constraints()[0] else {
        conjure_cp_core::bug!("expected an equality constraint")
    };
    let head = left.with_resolved(Clone::clone).unwrap();
    assert!(matches!(head, E::Sum(..)));
    let mut names = vec![];
    head.for_each_expression(&mut |e| {
        if let E::LettingApplication(_, call) = e {
            names.push(call.function.name().clone());
        }
    });
    assert_eq!(names, [Name::user("f39"), Name::user("f39")]);
    assert_eq!(eval_constant(&value(&m, "result")), Some(Literal::Int(7)));
}

#[test]
fn repeated_calls_share_the_same_index_requirement() {
    let mut source = String::from("letting f0(xs) be xs[1]\n");
    for i in 0..40 {
        writeln!(source, "letting f{}(xs) be f{i}(xs) + f{i}(xs)", i + 1).unwrap();
    }
    source.push_str("letting U be new type of size f40([1])\nfind u : U");
    let m = parse(&source);
    let f = declaration(&m, "f40").as_parameterised_letting().unwrap();
    assert_eq!(f.signature.operations.len(), 1);
    let printed = m.to_string();
    assert!(printed.contains("f40([1;int(1..1)])"));
    assert_eq!(parse(&printed).to_string(), printed);

    source.push_str("\nletting error be f40([false])");
    assert!(parse_essence(&source).is_err());
}

#[test]
fn projections_of_the_same_parameter_share_unknown_component_types() {
    for body in [
        "|defined(x)|",
        "|toSet(x)|",
        "|x[1]|",
        "|x.items|",
        "|x.items[1]|",
    ] {
        let mut source =
            format!("letting Row(D) be domain record {{items:D}}\nletting f0(x) be {body}\n");
        for i in 0..40 {
            writeln!(source, "letting f{}(x) be f{i}(x) + f{i}(x)", i + 1).unwrap();
        }
        let m = parse(&source);
        let f = declaration(&m, "f40").as_parameterised_letting().unwrap();
        // Check the required field at the call site, independently of
        // any extra fields. Indexing its payload needs a second operation.
        let expected = 1 + usize::from(body == "|x.items[1]|");
        assert_eq!(f.signature.operations.len(), expected, "{body}");
    }
    // Distinct positions can select different types from the same tuple.
    parse("letting check(t) be t[1] = 1 /\\ t[2]\nsuch that check((1,true))");
}

#[test]
fn a_domain_call_can_be_inspected_before_its_bounds_are_known() {
    let m = parse(
        "
        letting Prefix(n) be domain int(1..n)
        letting Vector(n,D) be domain matrix indexed by [Prefix(n)] of D
        given k : int(1..5)
        letting V be domain Vector(k, bool)
        find x : V
    ",
    );
    let v = declaration(&m, "V").domain().unwrap();
    assert!(matches!(v.as_unresolved(), Some(D::LettingApplication(_))));
    let (inner, axes) = declaration(&m, "x").domain().unwrap().as_matrix().unwrap();
    assert_eq!(inner.return_type(), ReturnType::Bool);
    assert!(matches!(
        axes[0].as_unresolved(),
        Some(D::LettingApplication(_))
    ));
    assert_eq!(axes[0].to_string(), "Prefix(k)");
    assert_eq!(
        axes[0].as_int().unwrap()[0].high().unwrap().to_string(),
        "k"
    );
    assert_eq!(v.to_string(), "Vector(k, bool)");
}

#[test]
fn a_partial_flatten_retains_the_inner_matrix_axis() {
    let m = parse(
        "
        letting rows(xs) be flatten(1, xs)
        letting a be rows([[[1,2;int(4..5)]]])
        such that a[1,4] = 1
    ",
    );
    let E::LettingApplication(_, call) = value(&m, "a") else {
        conjure_cp_core::bug!("expected a call to rows")
    };
    assert_eq!(call.result_axes, [ReturnType::Int, ReturnType::Int]);
    assert_eq!(
        eval_constant(&m.constraints()[0]),
        Some(Literal::Bool(true))
    );
}

#[test]
fn expanding_a_comprehension_allocates_fresh_locals_and_preserves_free_names() {
    let model = parse(
        "
        letting offset be 2
        letting row(x) be [x + offset + i | i : int(1..2)]
        find i : int(0..1)
        letting xs be row(i)
    ",
    );
    let E::LettingApplication(_, call) = value(&model, "xs") else {
        conjure_cp_core::bug!("expected a call to row")
    };
    let expand = || {
        let E::Comprehension(_, c) = call.expand_value() else {
            conjure_cp_core::bug!("expected a comprehension")
        };
        let local = c.symbols().iter_local().next().unwrap().1.clone();
        let mut refs = vec![];
        c.return_expression.for_each_expression(&mut |e| {
            if let E::Atomic(_, conjure_cp_core::ast::Atom::Reference(r)) = e {
                refs.push(r.ptr().clone());
            }
        });
        assert!(refs.contains(&declaration(&model, "offset")));
        assert!(refs.contains(&declaration(&model, "i")));
        assert!(refs.contains(&local));
        local
    };
    assert_ne!(expand(), expand());
}

#[test]
fn declared_members_share_the_type_variables_of_their_owner() {
    let model = parse(
        "
        letting make(D, old :: variant { Has : D, Empty }) be Has(true)
        letting replace(D, row :: record { item : D }) be record { item = true }
        letting Maybe be domain variant { Some : int, None }
        letting local(x :: variant { Some : bool, None }, y :: record { value : Maybe }) be Some(true)
        ",
    );
    for name in ["make", "replace"] {
        let def = declaration(&model, name)
            .as_parameterised_letting()
            .unwrap();
        let sig = &def.signature;
        assert_eq!(sig.types.get(sig.parameters[0].ty), ReturnType::Bool);
    }
    // The reference to Maybe does not redeclare Some in the inner scope.
    let local = declaration(&model, "local")
        .as_parameterised_letting()
        .unwrap();
    let sig = &local.signature;
    let some = sig.types.field(sig.result, &Name::user("Some")).unwrap();
    assert_eq!(sig.types.get(some), ReturnType::Bool);
}

#[test]
fn constructors_infer_only_the_alternatives_used() {
    let model = parse(
        "
        letting Maybe be domain variant { Some : int, None }
        letting Answer be domain variant { Yes, No }
        letting a be Some(2)
        letting b be variant { Some = 2 }
        letting both be [a, Yes]
        letting choose(x) be if x then b else Yes
        letting c be choose(true)
        letting d be match a { Some(i) --> Some(i), _ --> Yes }
    ",
    );
    let ReturnType::Variant(one) = value(&model, "a").return_type() else {
        conjure_cp_core::bug!("expected a variant")
    };
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].name, Name::user("Some"));
    assert_eq!(value(&model, "b").return_type(), ReturnType::Variant(one));
    let ReturnType::Matrix(element) = value(&model, "both").return_type() else {
        conjure_cp_core::bug!("expected a matrix")
    };
    let ReturnType::Variant(fields) = element.as_ref() else {
        conjure_cp_core::bug!("expected variant elements")
    };
    assert_eq!(
        fields
            .iter()
            .map(|f| f.name.to_string())
            .collect::<Vec<_>>(),
        ["Some", "Yes"]
    );
    for name in ["c", "d"] {
        assert_eq!(value(&model, name).return_type(), *element);
    }
}

#[test]
fn forwarded_arguments_keep_their_fields_and_input_constraints() {
    let source = "
        letting Key be domain record { key : int }
        letting Row be domain record { flag : bool, key : int }
        letting row be record { flag = true, key = 1 }
        letting keyOnly be record { key = 1 }
        letting keep(r :: Key) be r
        letting readFlag(r :: Row) be r.flag
        letting forward(r) be keep(r)
        letting both(r) be (keep(r),readFlag(r))
        letting pair be both(row)
        letting same(r :: Key) be r = keyOnly
        letting Maybe be domain variant { Some : int, None }
        letting Answer be domain variant { Yes, No }
        letting tag(x :: Maybe) be 1
        letting indirect(x) be tag(x)
        letting choice(x :: Maybe) be if true then x else Yes
        letting indirectChoice(x) be choice(x)
        letting valid be indirectChoice(None)
        letting ok be forward(row).flag
    ";
    assert_eq!(value(&parse(source), "ok").return_type(), ReturnType::Bool);
    for bad in [
        "same(row)",
        "indirect(Yes)",
        "choice(Yes)",
        "indirectChoice(Yes)",
        "both(keyOnly)",
        "row = keyOnly",
        "[keyOnly,row]",
    ] {
        assert!(
            parse_essence(&format!("{source}\nletting bad be {bad}")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn checks_at_the_call_site_include_indirect_requirements() {
    for source in [
        "letting pair(x) be [x]\nletting at(xs,i) be xs[i]\nletting t be at(pair(1),true)",
        "letting V(n) be domain matrix indexed by [int(1..n)] of bool\nfind x : V(3)\nsuch that x[true]",
        "letting at(xs,i) be xs[i]\nletting get(xs,i) be at(xs,i)\nletting t be get((1,true),3)",
        "letting prior(x) be fromSolution(x)\nletting iden(x) be x\nfind x : int(1..3)\ndominance relation pareto(minimising iden(prior(x)))",
        "letting rows(xs) be flatten(1,xs)\nletting a be rows([1,2])",
        "letting keys(f) be defined(f)\nletting t be keys(1)",
        "letting values(f) be range(f)\nletting t be 1 in values(sequence(true))",
        "letting groups(p) be parts(p)\nletting t be groups({1,2})",
        "letting asSet(x) be toSet(x)\nletting t be 1 in asSet([true])",
        "letting previous(x) be pred(x)\nletting n be previous(1)",
        "letting row(xs) be [y+1 | y <- xs]\nletting t be row({true})",
        "letting Row be domain record {a:bool}\nletting wrap(x) be record {a=x}\nletting get(r) be r.a\nletting t be get(wrap(true))+1",
        "letting Row(D) be domain record {a:D}\nfind r : Row(bool)\nsuch that r.a = 1",
        "letting Row be domain record {bar:int}\nletting pick(x) be x.foo\nletting t be pick(record {bar=1})",
        "letting f(D, x :: variant {Has:D, Empty}) be Has(true)\nletting V be domain variant {Has:int, Empty}\nletting t be f(int, Has(1))",
        "letting ix(xs,i) be xs[i]\nletting t be ix([1,2],true)",
        "letting first(x,y) be x\nletting belongs(x,s) be x in s\nletting t be first(1,belongs(1,bool))",
        "letting previous(x) be fromSolution(x)\nletting better(y) be y < previous(y)\nfind x : int(1..2)\ndominance relation better(x+1)",
        "letting previous(x) be fromSolution(x)\nfind x : int(1..2)\nsuch that previous(x) = 1",
        "letting V(n) be domain matrix indexed by [int(1..n)] of bool\nletting W(m) be domain V(m+1)\nfind k : int(1..2)\nfind x : W(k)",
    ] {
        assert!(parse_essence(source).is_err(), "accepted {source}");
    }
}

#[test]
fn serialised_calls_reconnect_to_definitions_and_formals() {
    let m = parse(
        "
        letting Colour be new type enum {red, green, blue}
        letting Between(a,b) be domain Colour(a..b)
        find c : Between(red,green)
        letting offset be 1
        letting Prefix(n) be domain int(1..n)
        letting inc(x) be x + offset
        letting sumInc(n) be sum i : Prefix(n) . inc(i)
        letting t be sumInc(2)
        letting bounded(n, x :: int) : Prefix(n) be x
        letting z be bounded(inc(2),3)
        letting vec be [inc(i) | i : Prefix(inc(1))]
        letting same(x, y) be x = y
        find y : Prefix(inc(2))
        such that same(y,t), z = vec[2]
    ",
    );
    let before = m.to_string();
    let json = serde_json::to_string(&SerdeModel::from(m)).unwrap();
    let m = serde_json::from_str::<SerdeModel>(&json)
        .unwrap()
        .initialise(Default::default())
        .unwrap();
    assert_eq!(m.to_string(), before);
    assert_eq!(eval_constant(&value(&m, "t")), Some(Literal::Int(5)));
    assert_eq!(eval_constant(&value(&m, "z")), Some(Literal::Int(3)));
    assert!(declaration(&m, "c").domain().unwrap().resolve().is_ok());
    assert_eq!(
        eval_constant(&m.constraints()[1]),
        Some(Literal::Bool(true))
    );
    assert_eq!(
        declaration(&m, "y")
            .domain()
            .unwrap()
            .resolve()
            .unwrap()
            .to_string(),
        "int(1..3)"
    );
}
