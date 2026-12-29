use serde::{Deserialize, Serialize};

use super::{
    Atom, DeclarationPtr, DomainPtr, Expression, Name, Reference, SymbolTablePtr,
    comprehension::Comprehension,
};
use uniplate::Uniplate;

/// Whether an objective is minimised or maximised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OptimiseDirection {
    Minimising,
    Maximising,
}

/// A single-objective optimisation statement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate)]
#[biplate(to=Expression)]
#[biplate(to=Atom)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Reference)]
#[biplate(to=Comprehension)]
#[biplate(to=DomainPtr)]
#[biplate(to=SymbolTablePtr)]
#[biplate(to=Name)]
pub struct Objective {
    pub direction: OptimiseDirection,
    pub expression: Expression,
}

impl std::fmt::Display for Objective {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keyword = match self.direction {
            OptimiseDirection::Minimising => "minimising",
            OptimiseDirection::Maximising => "maximising",
        };
        write!(f, "{keyword} {}", self.expression)
    }
}
