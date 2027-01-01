use ena::snapshot_vec::SnapshotVec;
use std::collections::VecDeque;

use crate::typing::{
    TypeError,
    types::{TyVarValue, Type},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeVariable(usize);

impl std::fmt::Display for TypeVariable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone)]
pub struct UnificationTable {
    values: Vec<TableEntry>,
    next_id: usize,
}

impl UnificationTable {
    pub fn new() -> Self {
        Self {
            values: Vec::new(),
            next_id: 0,
        }
    }

    pub fn new_key(&mut self, value: TyVarValue) -> TypeVariable {
        let id = self.next_id;
        self.values.push(TableEntry {
            value,
            rank: 1,
            parent: None,
        });
        self.next_id += 1;

        TypeVariable(id)
    }

    pub fn find(&mut self, var: TypeVariable) -> TypeVariable {
        let value = &self.values[var.0];
        let Some(parent) = value.parent else {
            return var;
        };

        let root_key = self.find(parent);
        self.values[var.0].parent = Some(root_key); // path compression
        root_key
    }

    pub fn probe_root(&mut self, var: TypeVariable) -> (TypeVariable, TableEntry) {
        let root_key = self.find(var);
        let root = &self.values[root_key.0];
        (root_key, root.clone())
    }
    pub fn probe_value(&mut self, var: TypeVariable) -> TyVarValue {
        self.probe_root(var).1.value
    }

    fn update_value(&mut self, root_key: TypeVariable, new_value: TyVarValue) {
        self.values[root_key.0].value = new_value;
    }

    pub fn unify_var_ty(
        &mut self,
        var: TypeVariable,
        ty: Type,
        pending: &mut VecDeque<(Type, Type)>,
    ) -> Result<(), TypeError> {
        if ty.contains_variable(var) {
            return Err(TypeError::InfiniteType(var, ty.clone()));
        }

        let value = self.probe_value(var);
        let TyVarValue::Unresolved(constraint) = value else {
            unreachable!()
        };

        constraint.unify_ty(&ty, pending)?;
        self.update_value(var, TyVarValue::Resolved(ty));
        Ok(())
    }

    pub fn unify_var_var(
        &mut self,
        left_var: TypeVariable,
        right_var: TypeVariable,
        pending: &mut VecDeque<(Type, Type)>,
    ) -> Result<(), TypeError> {
        let left_value = self.probe_value(left_var);
        let right_value = self.probe_value(right_var);

        let (TyVarValue::Unresolved(con1), TyVarValue::Unresolved(con2)) =
            (left_value, right_value)
        else {
            unreachable!()
        };

        if con1.contains_variable(right_var) {
            return Err(TypeError::InfiniteTypeConstraint(right_var, con1));
        }
        if con2.contains_variable(left_var) {
            return Err(TypeError::InfiniteTypeConstraint(left_var, con2));
        }

        let root_key = self.unify_roots(left_var, right_var);
        let new_value = con1.unify_constraint(con2, pending)?;
        self.values[root_key.0].value = TyVarValue::Unresolved(new_value);
        Ok(())
    }

    pub fn unify_roots(&mut self, left_key: TypeVariable, right_key: TypeVariable) -> TypeVariable {
        let (left_root_key, left_root) = self.probe_root(left_key);
        let (right_root_key, right_root) = self.probe_root(right_key);

        let (root_key, sub_key) = if left_root.rank >= right_root.rank {
            (left_root_key, right_root_key)
        } else {
            (right_root_key, left_root_key)
        };

        if left_root.rank == right_root.rank {
            self.values[left_root_key.0].rank += 1;
        }

        self.values[sub_key.0].parent = Some(root_key);
        root_key
    }
}

impl Default for UnificationTable {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct TableEntry {
    // key: TypeVariable,
    value: TyVarValue,
    rank: u32,
    parent: Option<TypeVariable>,
}

// impl UnificationTable<S> {
//     /// Starts a new snapshot. Each snapshot must be either
//     /// rolled back or committed in a "" (stack) order.
//     pub fn snapshot(&mut self) -> Snapshot<S> {
//         Snapshot {
//             marker: marker::PhantomData::<S>,
//             snapshot: self.values.start_snapshot(),
//         }
//     }
//
//     /// Reverses all changes since the last snapshot. Also
//     /// removes any keys that have been created since then.
//     pub fn rollback_to(&mut self, snapshot: Snapshot<S>) {
//         debug!("{}: rollback_to()", S::tag());
//         self.values.rollback_to(snapshot.snapshot);
//     }
//
//     /// Commits all changes since the last snapshot. Of course, they
//     /// can still be undone if there is a snapshot further out.
//     pub fn commit(&mut self, snapshot: Snapshot<S>) {
//         debug!("{}: commit()", S::tag());
//         self.values.commit(snapshot.snapshot);
//     }
//
//     /// Returns the keys of all variables created since the `snapshot`.
//     pub fn vars_since_snapshot(&self, snapshot: &Snapshot<S>) -> Range<S::Key> {
//         let range = self.values.values_since_snapshot(&snapshot.snapshot);
//         S::Key::from_index(range.start as u32)..S::Key::from_index(range.end as u32)
//     }
// }
