use std::fmt::Display;

use polyquine::Quine;
use serde::{Deserialize, Serialize};

use crate::ast::{Domain, DomainPtr, Moo, Name, Range};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Quine)]
pub struct EnumeratedType {
    pub name: Name,
    /// Declaration order. An empty list denotes an unbound `given T new type enum`.
    pub variants: Vec<Name>,
    /// Canonical source and declaration offset for a type exported from a module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

impl EnumeratedType {
    pub fn new(name: Name, variants: impl Into<Vec<Name>>) -> Self {
        Self {
            name,
            variants: variants.into(),
            origin: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.variants.is_empty()
    }

    pub fn len(&self) -> usize {
        self.variants.len()
    }
}

impl Moo<EnumeratedType> {
    pub fn to_domain(&self) -> DomainPtr {
        Domain::enumerated_ground(self.clone(), vec![Range::Unbounded])
    }
}

impl Display for EnumeratedType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = &self.name;
        write!(f, "enum {name}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Quine)]
pub struct EnumVariant {
    pub ty: Moo<EnumeratedType>,
    pub variant: u32,
}

impl EnumVariant {
    pub fn new(ty: Moo<EnumeratedType>, variant: u32) -> Self {
        Self { ty, variant }
    }

    pub fn name(&self) -> &Name {
        &self.ty.variants[self.variant as usize]
    }

    pub fn pred(&self) -> Option<EnumVariant> {
        if self.variant == 0 {
            return None;
        }

        Some(Self::new(self.ty.clone(), self.variant - 1))
    }

    pub fn succ(&self) -> Option<EnumVariant> {
        if self.variant as usize >= self.ty.variants.len().saturating_sub(1) {
            return None;
        }

        Some(Self::new(self.ty.clone(), self.variant + 1))
    }
}
