use std::collections::VecDeque;
use uniplate::Uniplate;

use super::{Expression, discriminant_from_value};

/// Stable handle for an expression node stored in an [`ExpressionArena`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExpressionNodeId(usize);

impl ExpressionNodeId {
    /// Returns the arena slot index for this node id.
    pub fn index(self) -> usize {
        self.0
    }
}

/// Arena-backed representation of an [`Expression`] tree.
///
/// The arena keeps direct parent/child links so callers can jump to known nodes without walking
/// down from the root each time. Subtree replacement preserves the replaced node's id and appends
/// the replacement descendants; descendants of the old subtree become unreachable from the root.
#[derive(Clone, Debug)]
pub struct ExpressionArena {
    nodes: Vec<ExpressionArenaNode>,
    root: ExpressionNodeId,
}

#[derive(Clone, Debug)]
struct ExpressionArenaNode {
    /// The expression payload, replaced with an empty tombstone when this node becomes
    /// unreachable.
    expr: Expression,
    parent: Option<ExpressionNodeId>,
    children: Vec<ExpressionNodeId>,
    /// Child generations already reflected in the stored payload.
    payload_child_generations: Vec<u32>,
    /// Counts of direct child expression variants.
    ///
    /// The rule prefilter asks this question extremely often. Keeping the small set of distinct
    /// variants here avoids rescanning every element of wide matrix literals after each rewrite.
    direct_child_discriminants: Vec<(usize, usize)>,
    reachable: bool,
    /// Position in the parent's expression-child sequence. `None` only for the root.
    child_slot: Option<usize>,
    /// Distance from the root, cached because the scheduler reads it frequently.
    depth: usize,
    /// Incremented when this node's rewrite-relevant content changes.
    generation: u32,
}

impl ExpressionArena {
    /// Builds an arena from an expression tree.
    pub fn from_root(root: Expression) -> Self {
        let mut arena = Self {
            nodes: Vec::new(),
            root: ExpressionNodeId(0),
        };
        arena.root = arena.push_subtree(root, None, None, 0);
        arena
    }

    /// Returns the root node id.
    pub fn root(&self) -> ExpressionNodeId {
        self.root
    }

    /// Returns the expression payload stored at `id`.
    pub fn expression(&self, id: ExpressionNodeId) -> &Expression {
        &self.node(id).expr
    }

    /// Returns the parent of `id`, or `None` for the root.
    pub fn parent(&self, id: ExpressionNodeId) -> Option<ExpressionNodeId> {
        self.node(id).parent
    }

    /// Returns the direct expression children of `id`.
    pub fn children(&self, id: ExpressionNodeId) -> &[ExpressionNodeId] {
        &self.node(id).children
    }

    /// Returns whether a direct child of `id` has the requested expression discriminant.
    pub(crate) fn has_direct_child_discriminant(
        &self,
        id: ExpressionNodeId,
        discriminant: usize,
    ) -> bool {
        self.node(id)
            .direct_child_discriminants
            .iter()
            .any(|&(candidate, count)| candidate == discriminant && count != 0)
    }

    /// Returns whether `id` is still reachable from the current root.
    pub fn is_reachable(&self, id: ExpressionNodeId) -> bool {
        self.node(id).reachable
    }

    /// Returns the depth of `id` below the root.
    pub fn depth(&self, id: ExpressionNodeId) -> usize {
        self.node(id).depth
    }

    /// Builds the current preorder path of `id`.
    ///
    /// Lexicographic ordering of these paths is the model preorder used by the rewriter. Paths
    /// are only materialised for the relatively rare ordering operations; storing one on every
    /// node makes building a deep arena quadratic in the tree depth.
    pub fn preorder_path(&self, id: ExpressionNodeId) -> Vec<usize> {
        let mut path = Vec::with_capacity(self.depth(id));
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            path.push(
                self.node(current)
                    .child_slot
                    .expect("non-root expression node must have a child slot"),
            );
            current = parent;
        }
        path.reverse();
        path
    }

    /// Returns the generation counter for `id`.
    pub fn generation(&self, id: ExpressionNodeId) -> u32 {
        self.node(id).generation
    }

    /// Records that rewrite-relevant content at `id` has changed.
    pub fn bump_generation(&mut self, id: ExpressionNodeId) {
        {
            let node = self.node_mut(id);
            node.generation = node.generation.wrapping_add(1);
        }
        self.expression(id).invalidate_cached_content_hash();
    }

    /// Replaces the subtree at `id` while preserving `id` itself.
    pub fn replace_subtree(&mut self, id: ExpressionNodeId, replacement: Expression) {
        self.assert_valid_id(id);
        replacement.invalidate_cached_content_hash();
        replacement.meta_ref().clear_cached_domain();
        let old_discriminant = discriminant_from_value(self.expression(id));
        let new_discriminant = discriminant_from_value(&replacement);
        let parent = self.parent(id);

        let old_children = self.children(id).to_vec();
        for old_child in old_children {
            self.mark_subtree_unreachable(old_child);
        }

        let child_depth = self.depth(id) + 1;
        let children = replacement
            .children()
            .into_iter()
            .enumerate()
            .map(|(child_index, child)| {
                self.push_subtree(child, Some(id), Some(child_index), child_depth)
            })
            .collect::<Vec<_>>();
        let mut direct_child_discriminants = Vec::new();
        for &child_id in &children {
            let discriminant = discriminant_from_value(self.expression(child_id));
            if let Some((_, count)) = direct_child_discriminants
                .iter_mut()
                .find(|(candidate, _)| *candidate == discriminant)
            {
                *count += 1;
            } else {
                direct_child_discriminants.push((discriminant, 1));
            }
        }

        let node = self.node_mut(id);
        node.expr = replacement;
        node.payload_child_generations = vec![0; children.len()];
        node.children = children;
        node.direct_child_discriminants = direct_child_discriminants;
        node.generation = node.generation.wrapping_add(1);

        if old_discriminant != new_discriminant
            && let Some(parent_id) = parent
        {
            self.replace_direct_child_discriminant(parent_id, old_discriminant, new_discriminant);
        }
    }

    /// Appends top-level constraints to the root expression.
    pub fn add_root_children(&mut self, children: Vec<Expression>) -> Vec<ExpressionNodeId> {
        let root = self.root;
        assert!(
            matches!(self.expression(root), Expression::Root(..)),
            "arena root is not an Expression::Root"
        );
        self.rebuild_payload_from_children(root);
        let first_new_child_index = self.children(root).len();

        let new_children = children
            .into_iter()
            .enumerate()
            .map(|(offset, child)| {
                self.push_subtree(child, Some(root), Some(first_new_child_index + offset), 1)
            })
            .collect::<Vec<_>>();
        self.node_mut(root)
            .children
            .extend(new_children.iter().copied());
        for &child_id in &new_children {
            let child_discriminant = discriminant_from_value(self.expression(child_id));
            self.increment_direct_child_discriminant(root, child_discriminant);
        }

        let appended: Vec<_> = new_children
            .iter()
            .map(|&child| self.direct_child_expression(child))
            .collect();
        let generations = new_children
            .iter()
            .map(|&child| self.generation(child))
            .collect::<Vec<_>>();
        let root_node = self.node_mut(root);
        let Expression::Root(_, payload) = &mut root_node.expr else {
            crate::bug!("arena root changed while appending constraints")
        };
        payload.extend(appended);
        root_node.payload_child_generations.extend(generations);
        root_node.generation = root_node.generation.wrapping_add(1);
        self.invalidate_expression_hashes_to_root(root);
        new_children
    }

    /// Rebuilds the stored expression payload at `id` from its direct arena children.
    ///
    /// Only children whose generation changed are copied into the payload, so refreshing a
    /// wide expression does not clone its unchanged siblings. Ancestor repair should walk
    /// upward so deeper nodes are refreshed first.
    pub fn rebuild_payload_from_children(&mut self, id: ExpressionNodeId) {
        let changed: Vec<_> = self
            .children(id)
            .iter()
            .enumerate()
            .filter_map(|(slot, &child)| {
                let generation = self.generation(child);
                (self.node(id).payload_child_generations.get(slot) != Some(&generation))
                    .then_some((slot, child, generation))
            })
            .collect();
        for (slot, child, generation) in changed {
            let child_expr = self.direct_child_expression(child);
            if !self
                .node_mut(id)
                .expr
                .try_replace_child_at(slot, child_expr)
            {
                // Some expression shapes do not support slot replacement.
                let children = self
                    .children(id)
                    .iter()
                    .map(|&child| self.direct_child_expression(child))
                    .collect();
                let rebuilt = self.expression(id).with_children(children);
                let generations = self
                    .children(id)
                    .iter()
                    .map(|&child| self.generation(child))
                    .collect();
                let node = self.node_mut(id);
                node.expr = rebuilt;
                node.payload_child_generations = generations;
                break;
            }
            self.node_mut(id).payload_child_generations[slot] = generation;
        }
        let node = self.node_mut(id);
        node.expr.meta_ref().clear_cached_domain();
        node.expr.invalidate_cached_content_hash();
        node.generation = node.generation.wrapping_add(1);
    }

    /// Syncs the parent payload after a direct child changed.
    ///
    /// Uses [`Uniplate::try_replace_child_at`](uniplate::Uniplate::try_replace_child_at) so
    /// same-arity updates avoid cloning siblings. The child's stored slot gives its position in
    /// the parent in O(1). Falls back to a full rebuild if the child is missing or in-place replace
    /// fails (e.g. arity mismatch).
    pub fn sync_payload_for_changed_child(
        &mut self,
        parent_id: ExpressionNodeId,
        child_id: ExpressionNodeId,
    ) {
        let Some(index) = self.direct_child_index(parent_id, child_id) else {
            self.rebuild_payload_from_children(parent_id);
            return;
        };

        let child_expr = self.direct_child_expression(child_id);
        let replaced = self
            .node_mut(parent_id)
            .expr
            .try_replace_child_at(index, child_expr);
        if !replaced {
            self.rebuild_payload_from_children(parent_id);
            return;
        }

        let generation = self.generation(child_id);
        let node = self.node_mut(parent_id);
        node.payload_child_generations[index] = generation;
        node.expr.meta_ref().clear_cached_domain();
        node.expr.invalidate_cached_content_hash();
        node.generation = node.generation.wrapping_add(1);
    }

    /// Returns `child_id`'s position among `parent_id`'s direct children.
    ///
    /// Checking the stored parent and child slot keeps this lookup safe for unreachable nodes
    /// whose relationship metadata is retained after subtree replacement.
    fn direct_child_index(
        &self,
        parent_id: ExpressionNodeId,
        child_id: ExpressionNodeId,
    ) -> Option<usize> {
        let child = self.node(child_id);
        if child.parent != Some(parent_id) {
            return None;
        }

        let index = child.child_slot?;
        (self.children(parent_id).get(index).copied() == Some(child_id)).then_some(index)
    }

    fn increment_direct_child_discriminant(&mut self, id: ExpressionNodeId, discriminant: usize) {
        let counts = &mut self.node_mut(id).direct_child_discriminants;
        if let Some((_, count)) = counts
            .iter_mut()
            .find(|(candidate, _)| *candidate == discriminant)
        {
            *count += 1;
        } else {
            counts.push((discriminant, 1));
        }
    }

    fn replace_direct_child_discriminant(
        &mut self,
        id: ExpressionNodeId,
        old_discriminant: usize,
        new_discriminant: usize,
    ) {
        let counts = &mut self.node_mut(id).direct_child_discriminants;
        let old_index = counts
            .iter()
            .position(|(candidate, _)| *candidate == old_discriminant)
            .expect("old direct-child discriminant must be indexed");
        counts[old_index].1 -= 1;
        if counts[old_index].1 == 0 {
            counts.swap_remove(old_index);
        }

        if let Some((_, count)) = counts
            .iter_mut()
            .find(|(candidate, _)| *candidate == new_discriminant)
        {
            *count += 1;
        } else {
            counts.push((new_discriminant, 1));
        }
    }

    /// Clears cached expression content hashes from `id` through the root.
    fn invalidate_expression_hashes_to_root(&mut self, id: ExpressionNodeId) {
        let mut node = Some(id);
        while let Some(node_id) = node {
            let parent = self.node(node_id).parent;
            self.expression(node_id).invalidate_cached_content_hash();
            node = parent;
        }
    }

    /// Rebuilds the expression tree reachable from the arena root.
    pub fn into_root_expression(self) -> Expression {
        self.expression_from(self.root)
    }

    /// Moves out the root payload when callers have kept ancestor payloads synchronized.
    ///
    /// Unlike [`Self::into_root_expression`], this does not recursively rebuild the tree. It is
    /// intended for the rewriter's settled arena, where every changed child has already been
    /// propagated to the root.
    pub(crate) fn into_synced_root_expression(self) -> Expression {
        self.nodes
            .into_iter()
            .nth(self.root.0)
            .expect("arena must contain its root node")
            .expr
    }

    fn direct_child_expression(&self, id: ExpressionNodeId) -> Expression {
        self.expression(id).clone()
    }

    /// Rebuilds the expression tree reachable from `id`.
    pub fn expression_from(&self, id: ExpressionNodeId) -> Expression {
        let node = self.node(id);
        let children = node
            .children
            .iter()
            .map(|child| self.expression_from(*child))
            .collect::<VecDeque<_>>();

        let rebuilt = node.expr.with_children(children);
        rebuilt.invalidate_cached_content_hash();
        rebuilt
    }

    /// Returns the number of slots currently allocated in the arena.
    ///
    /// This includes unreachable slots left behind by subtree replacement.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns true when the arena contains no nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Returns reachable node ids under `id` in rewriter preorder.
    pub fn reachable_subtree_ids(&self, id: ExpressionNodeId) -> Vec<ExpressionNodeId> {
        fn collect(
            arena: &ExpressionArena,
            node_id: ExpressionNodeId,
            nodes: &mut Vec<ExpressionNodeId>,
        ) {
            if !arena.is_reachable(node_id) {
                return;
            }
            nodes.push(node_id);
            for &child in arena.children(node_id) {
                collect(arena, child, nodes);
            }
        }

        let mut nodes = Vec::new();
        collect(self, id, &mut nodes);
        nodes
    }

    fn push_subtree(
        &mut self,
        expr: Expression,
        parent: Option<ExpressionNodeId>,
        child_slot: Option<usize>,
        depth: usize,
    ) -> ExpressionNodeId {
        expr.invalidate_cached_content_hash();
        expr.meta_ref().clear_cached_domain();
        let id = ExpressionNodeId(self.nodes.len());
        let child_exprs = expr.children();
        self.nodes.push(ExpressionArenaNode {
            expr,
            parent,
            children: Vec::new(),
            payload_child_generations: Vec::new(),
            direct_child_discriminants: Vec::new(),
            reachable: true,
            child_slot,
            depth,
            generation: 0,
        });

        let children: Vec<_> = child_exprs
            .into_iter()
            .enumerate()
            .map(|(child_index, child)| {
                self.push_subtree(child, Some(id), Some(child_index), depth + 1)
            })
            .collect();
        self.nodes[id.0].payload_child_generations = vec![0; children.len()];
        self.nodes[id.0].children = children;
        let child_discriminants = self.nodes[id.0]
            .children
            .iter()
            .map(|&child_id| discriminant_from_value(self.expression(child_id)))
            .collect::<Vec<_>>();
        for child_discriminant in child_discriminants {
            self.increment_direct_child_discriminant(id, child_discriminant);
        }

        id
    }

    fn mark_subtree_unreachable(&mut self, id: ExpressionNodeId) {
        if !self.node(id).reachable {
            return;
        }

        let children = std::mem::take(&mut self.node_mut(id).children);
        let node = self.node_mut(id);
        node.expr = Expression::Root(super::Metadata::new(), Vec::new());
        node.direct_child_discriminants.clear();
        node.reachable = false;
        node.generation = node.generation.wrapping_add(1);

        for child in children {
            self.mark_subtree_unreachable(child);
        }
    }

    fn node(&self, id: ExpressionNodeId) -> &ExpressionArenaNode {
        self.nodes
            .get(id.0)
            .unwrap_or_else(|| crate::bug!("invalid expression node id: {id:?}"))
    }

    fn node_mut(&mut self, id: ExpressionNodeId) -> &mut ExpressionArenaNode {
        self.nodes
            .get_mut(id.0)
            .unwrap_or_else(|| crate::bug!("invalid expression node id: {id:?}"))
    }

    fn assert_valid_id(&self, id: ExpressionNodeId) {
        let _ = self.node(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Metadata, Moo};

    fn int(value: i32) -> Expression {
        value.into()
    }

    fn eq(left: Expression, right: Expression) -> Expression {
        Expression::Eq(Metadata::new(), Moo::new(left), Moo::new(right))
    }

    fn root(exprs: Vec<Expression>) -> Expression {
        Expression::Root(Metadata::new(), exprs)
    }

    #[test]
    fn round_trips_expression_tree() {
        let expr = eq(int(1), eq(int(2), int(3)));
        let arena = ExpressionArena::from_root(expr.clone());

        assert_eq!(arena.into_root_expression(), expr);
    }

    #[test]
    fn records_parent_and_child_links() {
        let arena = ExpressionArena::from_root(eq(int(1), int(2)));
        let root = arena.root();
        let children = arena.children(root);

        assert_eq!(children.len(), 2);
        assert_eq!(arena.parent(root), None);
        assert_eq!(arena.parent(children[0]), Some(root));
        assert_eq!(arena.parent(children[1]), Some(root));
    }

    #[test]
    fn direct_child_discriminants_update_without_losing_duplicate_counts() {
        let mut arena = ExpressionArena::from_root(root(vec![int(1), int(2)]));
        let root_id = arena.root();
        let children = arena.children(root_id).to_vec();
        let atomic = discriminant_from_value(arena.expression(children[0]));
        let equality = discriminant_from_value(&eq(int(1), int(2)));

        assert!(arena.has_direct_child_discriminant(root_id, atomic));
        assert!(!arena.has_direct_child_discriminant(root_id, equality));

        arena.replace_subtree(children[0], eq(int(3), int(4)));
        assert!(arena.has_direct_child_discriminant(root_id, atomic));
        assert!(arena.has_direct_child_discriminant(root_id, equality));
        assert!(arena.has_direct_child_discriminant(children[0], atomic));

        arena.replace_subtree(children[1], eq(int(5), int(6)));
        assert!(!arena.has_direct_child_discriminant(root_id, atomic));
        assert!(arena.has_direct_child_discriminant(root_id, equality));
    }

    #[test]
    fn replacement_marks_old_descendants_unreachable_and_paths_new_children() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2)), int(3)]));
        let root_id = arena.root();
        let first_child = arena.children(root_id)[0];
        let old_left = arena.children(first_child)[0];

        arena.replace_subtree(first_child, eq(int(4), int(5)));

        assert!(!arena.is_reachable(old_left));
        assert_eq!(arena.preorder_path(first_child), &[0]);

        let new_children = arena.children(first_child);
        assert_eq!(arena.preorder_path(new_children[0]), &[0, 0]);
        assert_eq!(arena.preorder_path(new_children[1]), &[0, 1]);
        assert!(
            arena
                .reachable_subtree_ids(first_child)
                .contains(&new_children[0])
        );
        assert!(!arena.reachable_subtree_ids(first_child).contains(&old_left));
    }

    #[test]
    fn added_root_children_get_preorder_paths() {
        let mut arena = ExpressionArena::from_root(root(vec![int(1)]));
        let added = arena.add_root_children(vec![int(2), int(3)]);

        assert_eq!(added.len(), 2);
        assert_eq!(arena.preorder_path(added[0]), &[1]);
        assert_eq!(arena.preorder_path(added[1]), &[2]);
        assert_eq!(arena.parent(added[0]), Some(arena.root()));
        assert_eq!(arena.parent(added[1]), Some(arena.root()));
    }

    #[test]
    fn obtains_direct_child_indices_from_preorder_paths() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2)), int(3)]));
        let root_id = arena.root();
        let eq_id = arena.children(root_id)[0];
        let eq_children = arena.children(eq_id).to_vec();

        assert_eq!(arena.direct_child_index(root_id, eq_id), Some(0));
        assert_eq!(arena.direct_child_index(eq_id, eq_children[0]), Some(0));
        assert_eq!(arena.direct_child_index(eq_id, eq_children[1]), Some(1));
        assert_eq!(arena.direct_child_index(root_id, eq_children[0]), None);
        assert_eq!(arena.direct_child_index(eq_id, root_id), None);

        let added = arena.add_root_children(vec![int(4)]);
        assert_eq!(arena.direct_child_index(root_id, added[0]), Some(2));
    }

    #[test]
    fn direct_child_index_rejects_unreachable_replaced_children() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2))]));
        let root_id = arena.root();
        let eq_id = arena.children(root_id)[0];
        let old_left = arena.children(eq_id)[0];

        arena.replace_subtree(eq_id, eq(int(3), int(4)));

        assert!(!arena.is_reachable(old_left));
        assert_eq!(arena.direct_child_index(eq_id, old_left), None);
        assert_eq!(
            arena.direct_child_index(eq_id, arena.children(eq_id)[0]),
            Some(0)
        );
    }

    #[test]
    fn adding_root_children_bumps_root_generation() {
        let mut arena = ExpressionArena::from_root(root(vec![int(1)]));
        let root_id = arena.root();
        let before = arena.generation(root_id);

        arena.add_root_children(vec![int(2)]);

        assert_ne!(arena.generation(root_id), before);
    }

    #[test]
    fn replaces_subtree_without_changing_replaced_node_id() {
        let mut arena = ExpressionArena::from_root(eq(int(1), int(2)));
        let root = arena.root();
        let left = arena.children(root)[0];

        arena.replace_subtree(left, eq(int(3), int(4)));

        assert_eq!(arena.children(root)[0], left);
        assert_eq!(arena.parent(arena.children(left)[0]), Some(left));
        assert_eq!(arena.into_root_expression(), eq(eq(int(3), int(4)), int(2)));
    }

    #[test]
    fn rebuilds_ancestor_payload_after_child_replacement() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2))]));
        let root_id = arena.root();
        let eq_id = arena.children(root_id)[0];
        let left = arena.children(eq_id)[0];
        let old_eq_hash = arena.expression(eq_id).cached_content_hash();
        let old_root_hash = arena.expression(root_id).cached_content_hash();

        arena.replace_subtree(left, int(3));
        arena.rebuild_payload_from_children(eq_id);
        arena.rebuild_payload_from_children(root_id);

        assert_eq!(arena.expression(eq_id), &eq(int(3), int(2)));
        assert_eq!(arena.expression(root_id), &root(vec![eq(int(3), int(2))]));
        assert_ne!(arena.expression(eq_id).cached_content_hash(), old_eq_hash);
        assert_ne!(
            arena.expression(root_id).cached_content_hash(),
            old_root_hash
        );
    }

    #[test]
    fn incremental_rebuild_handles_multiple_batches_and_changed_arity() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2)), int(9)]));
        let root_id = arena.root();
        let eq_id = arena.children(root_id)[0];
        let children = arena.children(eq_id).to_vec();
        arena.replace_subtree(children[0], int(3));
        arena.replace_subtree(children[1], int(4));
        arena.rebuild_payload_from_children(eq_id);
        arena.rebuild_payload_from_children(root_id);
        assert_eq!(
            arena.expression(root_id),
            &root(vec![eq(int(3), int(4)), int(9)])
        );

        arena.replace_subtree(eq_id, root(vec![int(5), int(6), int(7)]));
        let child = arena.children(eq_id)[2];
        arena.replace_subtree(child, int(8));
        arena.rebuild_payload_from_children(eq_id);
        arena.rebuild_payload_from_children(root_id);
        assert_eq!(
            arena.expression(root_id),
            &root(vec![root(vec![int(5), int(6), int(8)]), int(9)])
        );

        let added = arena.add_root_children(vec![int(10)]);
        arena.replace_subtree(added[0], int(11));
        arena.rebuild_payload_from_children(root_id);
        assert_eq!(
            arena.expression(root_id),
            &root(vec![root(vec![int(5), int(6), int(8)]), int(9), int(11)])
        );
    }

    #[test]
    fn sync_and_rebuild_agree_after_child_replacement() {
        let mut sync_arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2)), int(9)]));
        let mut rebuild_arena = sync_arena.clone();

        for arena in [&mut sync_arena, &mut rebuild_arena] {
            let root_id = arena.root();
            let eq_id = arena.children(root_id)[0];
            let left = arena.children(eq_id)[0];
            arena.replace_subtree(left, int(3));
        }

        let sync_root = sync_arena.root();
        let sync_eq = sync_arena.children(sync_root)[0];
        let sync_left = sync_arena.children(sync_eq)[0];
        sync_arena.sync_payload_for_changed_child(sync_eq, sync_left);
        sync_arena.sync_payload_for_changed_child(sync_root, sync_eq);

        let rebuild_root = rebuild_arena.root();
        let rebuild_eq = rebuild_arena.children(rebuild_root)[0];
        rebuild_arena.rebuild_payload_from_children(rebuild_eq);
        rebuild_arena.rebuild_payload_from_children(rebuild_root);

        assert_eq!(
            sync_arena.into_root_expression(),
            rebuild_arena.into_root_expression()
        );
    }

    #[test]
    fn syncs_same_arity_ancestor_payload_without_full_rebuild() {
        let mut arena = ExpressionArena::from_root(root(vec![eq(int(1), int(2)), int(9)]));
        let root_id = arena.root();
        let eq_id = arena.children(root_id)[0];
        let left = arena.children(eq_id)[0];
        let untouched = arena.children(root_id)[1];
        let untouched_before = arena.expression(untouched).clone();

        arena.replace_subtree(left, int(3));
        arena.sync_payload_for_changed_child(eq_id, left);
        arena.sync_payload_for_changed_child(root_id, eq_id);

        assert_eq!(arena.expression(eq_id), &eq(int(3), int(2)));
        assert_eq!(
            arena.expression(root_id),
            &root(vec![eq(int(3), int(2)), int(9)])
        );
        // Sibling payload slot is left in place (same expression value / identity of content).
        assert_eq!(arena.expression(untouched), &untouched_before);
        assert_eq!(
            arena.into_root_expression(),
            root(vec![eq(int(3), int(2)), int(9)])
        );
    }

    #[test]
    fn syncs_wide_matrix_child_slot_in_place() {
        use crate::ast::{AbstractLiteral, Domain, Range};
        use crate::into_matrix_expr;

        let elems: Vec<Expression> = (0..32).map(int).collect();
        let matrix = into_matrix_expr![elems; Domain::int(vec![Range::Bounded(1, 32)])];
        let mut arena =
            ExpressionArena::from_root(Expression::And(Metadata::new(), Moo::new(matrix)));
        let and_id = arena.root();
        let matrix_id = arena.children(and_id)[0];
        let target = arena.children(matrix_id)[17];

        arena.replace_subtree(target, int(99));
        arena.sync_payload_for_changed_child(matrix_id, target);
        arena.sync_payload_for_changed_child(and_id, matrix_id);

        let Expression::And(_, inner) = arena.expression(and_id) else {
            crate::bug!("expected And");
        };
        let Expression::AbstractLiteral(_, AbstractLiteral::Matrix(elems, _)) = inner.as_ref()
        else {
            crate::bug!("expected matrix");
        };
        assert_eq!(elems.len(), 32);
        assert_eq!(elems[17], int(99));
        assert_eq!(elems[0], int(0));
        assert_eq!(elems[31], int(31));
    }

    #[test]
    fn appending_constraints_preserves_pending_child_updates() {
        let mut arena = ExpressionArena::from_root(root(vec![int(1)]));
        let root_id = arena.root();
        let first = arena.children(root_id)[0];
        arena.replace_subtree(first, int(2));
        arena.add_root_children(vec![int(3)]);
        assert_eq!(arena.expression(root_id), &root(vec![int(2), int(3)]));
        arena.replace_subtree(first, int(4));
        arena.rebuild_payload_from_children(root_id);
        assert_eq!(arena.expression(root_id), &root(vec![int(4), int(3)]));
    }

    #[test]
    fn appends_root_children() {
        let mut arena = ExpressionArena::from_root(root(vec![int(1)]));

        arena.add_root_children(vec![int(2), int(3)]);

        assert_eq!(
            arena.into_root_expression(),
            root(vec![int(1), int(2), int(3)])
        );
    }
}
