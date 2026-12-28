use core::fmt;
use std::fmt::Debug;
use arbitrary::{Arbitrary, Unstructured};
// Entrypoint of the fuzzer, each set of random bits will be converted into a "Problem" and then this will be converted into appropriate strings

pub struct Problem(pub Vec<Stmt>);

impl fmt::Debug for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.transform())
    }
    
}

impl <'a> Arbitrary <'a> for Problem {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self>{
        // select an arbitrary number of statements to create, range can be changed to increase this
        let num_statments = u.int_in_range(1..=6)?;

        // declare an empty global variable scope that will be used and populated throughout the problem
        let mut global_vars = Vec::new();

        // declare an empty vec to populate with stmts that will be returned
        let mut statements = Vec::new();

        // generate first an empty declaration since there must always be at least one
        for _ in 0..num_statments {
            // if no variables have been declared then generate a declaration
            // have there be a 50/50 ratio of declaration or constraint... can be modified by changing u.ratio()
            if global_vars.is_empty() || u.ratio(1,2)? {
                let decl = gen_declaration(u, &mut global_vars)?;
                statements.push(Stmt::Decl(decl));
            } else {
                let constraint = gen_constraint(u, &global_vars)?;
                statements.push(Stmt::Constraint(constraint));
            }
        }

        Ok(Problem(statements))
    }
}


// Statements are what compose a program
#[derive(Debug)]
pub enum Stmt {
    Decl(DeclStmt),
    Constraint(ConstraintStmt)
}


// Declaration Statements
#[derive(Debug)]
pub enum DeclStmt {
    FindStmt(Vec<Var>, Domain), 
    LettingStmt(Vec<Var>, Domain)
    // TODO: eventually if we want to fuzz with params, add given statments
    // GivenStmt(Vec<Var>, Domain),
}

// Constraint Statements
#[derive(Debug)]
pub enum ConstraintStmt {
    SuchThatStmt(Vec<BoolExpr>),

    // TODO: expand to allow for objective and branching statements alongside where statements when parameter files are added
    // WhereStmt(Vec<BoolExpr>),
}

fn gen_declaration(u: &mut Unstructured, global_vars: &mut Vec<Var>) -> arbitrary::Result<DeclStmt> {
    // select random number of declarations to generate 
    let num_vars = u.int_in_range(1..=3)?;
    let mut local_vars = Vec::new();
    
    // select random variables to declare
    for _ in 0..num_vars {
        let v: Var = u.arbitrary()?;
        if !global_vars.contains(&v) && !local_vars.contains(&v) {
            local_vars.push(v);
            global_vars.push(v);
        }
    }
    if local_vars.is_empty() {
        return Err(arbitrary::Error::IncorrectFormat);
    }
    // create a domain
    let domain : Domain = u.arbitrary()?;
    if u.arbitrary()? {
        Ok(DeclStmt::FindStmt(local_vars, domain))
    } else {
        Ok(DeclStmt::LettingStmt(local_vars, domain))
    }
}



fn gen_constraint(u: &mut Unstructured, vars: &[Var]) -> arbitrary::Result<ConstraintStmt> {
    // pick an arbitrary number of constraints to generate, current limit is arbitrary
    let num_constraints = u.int_in_range(1..=3)?;
    let mut expr = Vec::new();

    // generate an arbitrary list of boolean expressions
    for _ in 0..num_constraints{
        expr.push(gen_bool_expr(u, vars)?);
    }

    Ok(ConstraintStmt::SuchThatStmt(expr))

    // TODO: since were cannot reference decision variables, will need to modify and keep track of those 
    // pick the kind of constraint to use in an arbitrary manner
    // if u.arbitrary()? {
    //     Ok(ConstraintStmt::WhereStmt(expr))
    // } else {
    //     Ok(ConstraintStmt::SuchThatStmt(expr))
    // }
}

// Domains for declaration statements to use
#[derive(Arbitrary, Debug)]
pub enum Domain{
    Bool, 
    // Int, //for some reason this doesn't work...... :///
    IntRange(Vec<Range>)  // TODO Add limitation to integers so that they are between -2**62+1 to 2**62-1
    // eventually allow for more domains
}

// Domain integer ranges, so it is ensured that the integers are not invalid 
#[derive(Debug)]
pub enum Range {
    Single(i32),
    Between(i32, i32)
}

impl <'a> arbitrary::Arbitrary <'a> for Range {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self>{
        if u.arbitrary()? {
            Ok(Range::Single(u.arbitrary()?))
        } else {
            let lower: i32 = u.arbitrary()?;
            let upper = u.int_in_range(lower ..=i32::MAX)?;
            Ok(Range::Between(lower, upper))
        }
    }
}

// Boolean expressions
#[derive(Debug)]
pub enum BoolExpr {
    Eq(Var, Expr),
    Neq(Var, Expr),
}

fn gen_bool_expr(u: &mut Unstructured, vars: &[Var]) -> arbitrary::Result<BoolExpr> {
    // select a variable to set the constraint on
    let var = *u.choose(vars)?;
    let rhs = gen_expr(u, 4, vars)?;
    if u.arbitrary()? {
        Ok(BoolExpr::Eq(var, rhs))
    } else {
        Ok(BoolExpr::Neq(var, rhs))
    }
}


// Expressions that can be generated with variables and integers
#[derive(Debug)]
pub enum Expr {
    Lit(i32),
    Var(Var),
    Unary(Box<Expr>),
    Binary(Box<Expr>, Operand, Box<Expr>),
}


fn gen_expr(u: &mut Unstructured, depth: u32, vars: &[Var]) -> arbitrary::Result<Expr> {
    // u.ratio can be modified to increase or decrease the chances of creating an additional depth to the expression
    if depth == 0 || u.ratio(1,4)? {
        // if we are finding an expression with variables, then there should be vars in the scope
        if !vars.is_empty() && u.arbitrary()? {
            return Ok(Expr::Var(*u.choose(vars)?))
        }
        return Ok(Expr::Lit(u.arbitrary()?))
    }
    Ok (match u.int_in_range(0..=2)? {
        0 => Expr::Unary(Box::new(gen_expr(u, depth-1, vars)?)),
        _ => Expr::Binary(
            Box::new(gen_expr(u, depth-1, vars)?),
            u.arbitrary()?,
            Box::new(gen_expr(u, depth-1, vars)?),
        ),
    })
}

#[derive(Arbitrary, Debug, Clone, Copy)]
pub enum Operand {Add, Sub, Mul, Div}


// struct to create a variable that can be used in the sample code
// the limited selection of variables
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Var(u8);

const VAR_OPTION: [&str; 6] = ["x", "y", "z", "a", "b", "c"];

impl Var {
    pub fn var(self) -> & 'static str {
        VAR_OPTION[self.0 as usize % VAR_OPTION.len()]
    }
}

// derives an arbitrary var
impl <'a> arbitrary::Arbitrary<'a> for Var {
    fn arbitrary (u: &mut arbitrary::Unstructured<'a>) -> arbitrary::Result<Self> {
       Ok(Var(u.int_in_range(0..=(VAR_OPTION.len() as u8 -1))?))
    }
}




