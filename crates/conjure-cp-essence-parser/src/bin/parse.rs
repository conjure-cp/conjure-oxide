use conjure_cp_core::ast::{Model, SymbolTablePtr};
use conjure_cp_essence_parser::{
    expression::parse_expression,
    parse_essence, parse_exprs, parse_model, parse_program,
    typing::{Infer, TypeInference},
};

static PROGRAM: &str = "
letting a be 5
letting b be true
find c: bool such that c = a < b
";

fn main() {
    let (mut model, _) = parse_essence(PROGRAM).unwrap();
    // let env = im::HashMap::new();
    infer_on_model(model);
    // dbg!(&expr);
    // dbg!(inf.infer(env, &mut expr));
    // dbg!(&inf);
}

pub fn infer_on_model(mut model: Model) {
    let mut inf = TypeInference::new();
    for (name, decl) in model.symbols_mut().iter_local_mut() {
        dbg!(name, decl);
    }
}

// fn main() {
//     let symbols = SymbolTablePtr::new();
//     let mut expr = parse_essence(PROGRAM).unwrap();
//     let mut inf = TypeInference::new();
//     let env = im::HashMap::new();
//     dbg!(&expr);
//     dbg!(inf.infer(env, &mut expr));
//     dbg!(&inf);
// }
