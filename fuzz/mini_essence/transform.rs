// this will convert the ast to a string for the fuzzer to work with
use crate::mini_essence::grammar::*;

impl Problem {
    pub fn transform(&self) -> String {
        let mut problem = String::new();
        for stmt in &self.0 {
            problem.push_str(stmt.transform().as_str());
            problem.push_str("\n");
        }
        return problem;
    }
}

impl Stmt {
    fn transform(&self) -> String {
        match self {
            Self::Decl(stmt) => stmt.transform(),
            Self::Constraint(stmt) => stmt.transform()
        }
    }
}

// TODO: iter through the vectors and format them as strings
impl DeclStmt {
    fn transform(&self) -> String {
        match self {
            Self::FindStmt(vars, domain) => {
                let mut variables = String::new();
                variables.push_str(vars[0].var());
                if vars.len() > 1 {
                    for var in vars.iter().skip(1) {
                        variables.push_str(" ,");
                        variables.push_str(var.var());
                    }
                }
                format!("find {} : {}", variables, domain.transform())
            },
            
            // TODO: add back in given statements once parameters are added
            // Self::GivenStmt(vars, domain) => {
            //     let mut variables = String::new();
            //     variables.push_str(vars[0].var());
            //     if vars.len() > 1 {
            //         for var in vars.iter().skip(1) {
            //             variables.push_str(" ,");
            //             variables.push_str(var.var());
            //         }
            //     }
            //     format!("given {} : {}", variables, domain.transform())
            // },
        }
    }
}

impl ConstraintStmt {
    fn transform(&self) -> String {
        match self {
            Self::SuchThatStmt(expression) => {
                let mut expressions = String::new();
                expressions.push_str(expression[0].transform().as_str());
                if expression.len() > 1 {
                    for bool_expr in expression.iter().skip(1) {
                        expressions.push_str(", ");
                        expressions.push_str(bool_expr.transform().as_str());
                    }
                }
                format!("such that {}", expressions)
            },
        }
    }
}

impl Domain {
    fn transform(&self) -> String {
        match self {
            Self::Bool => "bool".to_string(),
            Self::Int => "int".to_string(),
            Self::IntRange(range) => {
                let mut ranges = String::new();
                if range.len() == 0 {
                    return "int(..)".to_string();
                } else {
                    ranges.push_str(range[0].transform().as_str());
                    if range.len() > 1 {
                        for num in range.iter().skip(1) {
                            ranges.push_str(" ,");
                            ranges.push_str(num.transform().as_str());
                        }
                    }
                }
                return format!("int({})", ranges)
            },
        }
    }
}

impl Range {
    fn transform(&self) -> String {
        match self {
            Self::Single(num) => num.to_string(),
            Self::Between(lower, upper) => format!("{}..{}", lower.to_string(), upper.to_string())
        }

    }
}

impl BoolExpr {
    fn transform(&self) -> String {
        match self {
            Self::Eq(var, expr) => format!("{} = {}", var.var(), expr.transform()),
            Self::Neq(var, expr) => format!("{} != {}", var.var(), expr.transform()),
        }
    }
}

impl Expr {
    fn transform(&self) -> String {
        match self {
            Self::Var(var) => var.var().to_string(),
            Self::Lit(num) => num.to_string(),
            Self::Unary(expr) => format!("-{}", expr.transform()),
            Self::Binary(lh, op, rh) => format!("{} {} {}", lh.transform(), op.transform(), rh.transform()),
        }
    }
}


impl Operand {
    const fn transform(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
        }
    }
}
