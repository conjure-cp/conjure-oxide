
use arbitrary::Arbitary;


pub struct Problem(pub Vec<Stmt>);

// entry point of program... RAH
pub enum Stmt {
    Decl_Stmt(),
    Constraint_Stmt()
}

#[derive(Arbitary)]
pub enum Decl_Stmt {
    Find_Stmt(), // TODO: what should find and given contain as stmts? sort this out, and create new typs if they dont exist
    Given_Stmt(),
    // TODO: eventually if we want to fuzz with params, add letting statmenets
}

#[derive(Arbitary)]
pub enum Constraint_Stmt {
    Where_Stmt(), // TODO: what should where and such contain as stmts? sort this out, and create new types if they dont exist
    Such_That_Stmt(),
    // TODO: expand to allow for objective and branching statements
}

// TODO: impl arbitrary for Problem
impl <'a> Arbitary <'a> for Problem {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self>{

    }
}



// TODO: impl arbitrary for Decl Stmt

// TODO: impl arbitrary for Constraint Stmt







// Enum that allows us to generate an expression that contains variables
#[derive(Arbitary)]
pub enum Expr {
    Lit(i32),
    Var(Var),
    Unary(Box<Expr>),
    Binary(Box<Expr>, Operand, Box<Expr>),
}

#[derive(Arbitary)]
pub enum Operand {Add, Sub, Mul, Div}

fn gen_expr(u: &mut Unstructured, depth: u32, vars: &[Var]) -> arbitrary::Result<Expr> {
    // u.ratio can be modified to increase or decrease the chances of creating an additional 
    if depth == 0 || u.ratio(1,4) {
        // if we are finding an expression with variables, then there should be vars in the scope
        if !vars.is_empty() {
            return Ok(Expr::Var(*u.choose(vars)?));
        }
        return Ok(Expr::Lit(u.arbitrary()?));
    }
    Ok (match u.int_in_range(0..=2)? {
        0 => Expr::Unary(Box::new(gen_expr(u, depth-1, vars)?)),
        _ => Expr::Binary(
            Box::new(gen_expr(u, depth-1, vars)?),
            u.arbitrary,
            Box::new(gen_expr(u, depth-1, vars)?),
        ),
    })
}


// struct to create a variable that can be used in the sample code
// the limited selection of variables is to ensure that the 
#[derive(Arbitary)]
pub struct Var(u8);

const var_options: [&str] = ["x", "y", "z", "a", "b", "c"];

impl Var {
    const fn var(self) -> & 'static str {
        var_options[self % len(var_options)]
    }
}

// derives an arbitrary var
impl <'a> arbitrary::Arbitary<'a> for Var {
    fn arbitrary (u: &mut arbitrary::Unstructured<'a>) -> arbitrary::Result<Self> {
       Ok(Var(<u8 as arbitrary::Arbitary<'a>>::arbitrary(u)? % len(var_options))); 
    }
}










// TODO: sort out as_str implementations
// impl Expr {
//     const fn as_str(self) -> &'static str {
//         match self {
//             Self::Lit(ref num) => num.to_string(),
//             Self::Unary(ref expr) => "-" + expr.as_str(),
//             Self::Binary(ref lh, ref op, ref rh) => lh.as_str() + op.as_str() + rh.as_str(),
//         }
//     }
// }


// impl Operand {
//     const fn as_str(self) -> &'static str {
//         match self {
//             Self::Add => "+",
//             Self::Sub => "-",
//             Self::Mul => "*",
//             Self::Div => "/",
//         }
//     }
// }

// impl <'a> arbitrary::Arbitary<'a> for Expr {
//     fn arbitrary(u: &mut arbitrary::Unstructured<'a>) -> arbitrary::Result<Self> {
//         // 8 is an arbitrary depth that I have chosen for now, this can be modified and changed in the future
//         gen_expr(u, 8);
//     }
// }