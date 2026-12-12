use conjure_cp_core::ast::SymbolTablePtr;
use conjure_cp_essence_parser::{
    expression::parse_expression, parse_exprs, parse_program, typing::Infer, typing::TypeInference,
};

fn main() {
    let symbols = SymbolTablePtr::new();
    let mut expr = parse_exprs("sum(1, 2)", symbols).unwrap().pop().unwrap();
    let mut inf = TypeInference::new();
    let env = im::HashMap::new();
    dbg!(&expr);
    dbg!(inf.infer(env, &mut expr));
    dbg!(&inf.constraints);
    dbg!(inf.unification());
}
