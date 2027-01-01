use super::{
    AtomKind, RewriteError, RuleFailureInvalidation, RulePrefilter, RuleSet,
    resolve_rules::RuleData,
};
use crate::{
    Model,
    ast::{
        Atom, Expression as Expr, ExpressionArena, ExpressionNodeId, Metadata, Name,
        discriminant_from_value, finish_root_evaluator_normalisation, normalise_evaluator_local,
        normalise_root_constraint_deep,
    },
    bug,
    collections::{HashMap, HashMapExt, HashSet, HashSetExt},
    domain_tightening::tighten_domains_from_constraints,
    objective::introduce_objective_auxiliary,
    rule_engine::{
        get_rules_grouped,
        rewriter_common::{
            NoopObserver, RuleAttemptObserver, RuleAttemptStatus, RuleResult,
            VariableDeclarationSnapshot, choose_rule_result_index, log_rule_application,
            rewritable_letting, root_variable_snapshot_for_default_trace,
            snapshot_symbols_after_effect, try_rewrite_value_letting_once,
        },
    },
    settings::{
        RewriteConfig, Rewriter, default_rule_trace_enabled, rule_attempt_trace_enabled,
        rule_trace_enabled, set_current_rewriter,
    },
    stats::RewriterStats,
};

use itertools::Itertools;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    fmt::Write as FmtWrite,
    fs::{self, OpenOptions},
    io::Write as IoWrite,
    path::PathBuf,
    time::Instant,
};
use tracing::trace;

// Rewriter selection invariant:
//
// 1. Higher rule priority wins.
// 2. Within one priority, an expression is tried before its descendants.
//
// Consequently, if A contains B and both are rewriteable at the same priority, A must be selected
// first. If A rewrites, old descendants such as B are not considered; descendants are only
// scheduled when no enclosing expression rewrites first. The rewriter does not require old full-scan
// preorder between unrelated sibling subtrees.
// This is a semantic requirement of the rewriter, not merely a scheduling optimisation.
//
// Rule side effects:
//
// A selected rule always replaces the focused expression. It may also append top-level constraints,
// append CNF clauses, add symbol declarations, or change existing symbol declarations (for example
// by tightening a domain). Rewriting a value-letting surface writes the replacement expression back
// to that symbol declaration. Symbol changes invalidate rule-application context caches; changed
// declarations and CNF effects may require rebuilding rewrite surfaces from the model.

#[cfg(debug_assertions)]
use crate::ast::assertions::debug_assert_model_well_formed;

type ApplicableRule<'a, CtxFnType> = (
    RuleResult<'a>,
    usize,
    Expr,
    CtxFnType,
    Option<VariableDeclarationSnapshot>,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScheduledMode {
    /// Check only this node at the scheduled rule level.
    CheckNode,
    /// Traverse this subtree at the scheduled level and carry it forward if it survives.
    TraverseSubtreeRoot,
    /// Traverse this descendant at the current level only; the root carries future levels.
    TraverseSubtreeDescendant,
}

impl ScheduledMode {
    fn includes(self, other: Self) -> bool {
        matches!(
            (self, other),
            (ScheduledMode::TraverseSubtreeRoot, ScheduledMode::CheckNode)
                | (
                    ScheduledMode::TraverseSubtreeRoot,
                    ScheduledMode::TraverseSubtreeRoot
                )
                | (
                    ScheduledMode::TraverseSubtreeRoot,
                    ScheduledMode::TraverseSubtreeDescendant
                )
                | (
                    ScheduledMode::TraverseSubtreeDescendant,
                    ScheduledMode::CheckNode
                )
                | (
                    ScheduledMode::TraverseSubtreeDescendant,
                    ScheduledMode::TraverseSubtreeDescendant
                )
                | (ScheduledMode::CheckNode, ScheduledMode::CheckNode)
        )
    }

    fn descends_on_failure(self) -> bool {
        matches!(
            self,
            ScheduledMode::TraverseSubtreeRoot | ScheduledMode::TraverseSubtreeDescendant
        )
    }

    fn next_self_mode(self) -> Option<Self> {
        match self {
            ScheduledMode::CheckNode => Some(ScheduledMode::CheckNode),
            ScheduledMode::TraverseSubtreeRoot => Some(ScheduledMode::TraverseSubtreeRoot),
            ScheduledMode::TraverseSubtreeDescendant => None,
        }
    }

    fn advances_as_subtree(self) -> bool {
        matches!(self, ScheduledMode::TraverseSubtreeRoot)
    }
}

#[derive(Default, Debug)]
struct WorklistModeCounts {
    check_node: usize,
    traverse_subtree: usize,
}

impl WorklistModeCounts {
    fn increment(&mut self, mode: ScheduledMode) {
        self.add(mode, 1);
    }

    fn add(&mut self, mode: ScheduledMode, value: usize) {
        match mode {
            ScheduledMode::CheckNode => self.check_node += value,
            ScheduledMode::TraverseSubtreeRoot | ScheduledMode::TraverseSubtreeDescendant => {
                self.traverse_subtree += value
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum WorklistStaleReason {
    ModeMismatch,
    MissingSurface,
    InactiveSurface,
    UnreachableNode,
    GenerationMismatch,
}

#[derive(Default, Debug)]
struct WorklistStaleReasonCounts {
    mode_mismatch: WorklistModeCounts,
    missing_surface: WorklistModeCounts,
    inactive_surface: WorklistModeCounts,
    unreachable_node: WorklistModeCounts,
    generation_mismatch: WorklistModeCounts,
}

impl WorklistStaleReasonCounts {
    fn increment(&mut self, reason: WorklistStaleReason, mode: ScheduledMode) {
        match reason {
            WorklistStaleReason::ModeMismatch => self.mode_mismatch.increment(mode),
            WorklistStaleReason::MissingSurface => self.missing_surface.increment(mode),
            WorklistStaleReason::InactiveSurface => self.inactive_surface.increment(mode),
            WorklistStaleReason::UnreachableNode => self.unreachable_node.increment(mode),
            WorklistStaleReason::GenerationMismatch => self.generation_mismatch.increment(mode),
        }
    }
}

#[derive(Default)]
struct DirtyTrace {
    enabled: bool,
    destination: DirtyTraceDestination,
    passes: usize,
    priority_scans: usize,
    expression_visits: usize,
    attempted_expressions: usize,
    rule_attempts: usize,
    rewrites: usize,
    value_letting_rewrites: usize,
    side_effects_kept_in_arena: usize,
    replacement_subtree_clears: usize,
    worklist_enqueues: usize,
    worklist_pops: usize,
    worklist_stale_pops: usize,
    worklist_enqueues_by_mode: WorklistModeCounts,
    worklist_pops_by_mode: WorklistModeCounts,
    worklist_stale_pops_by_mode: WorklistModeCounts,
    worklist_stale_pops_by_reason: WorklistStaleReasonCounts,
    worklist_no_candidate_pops_by_mode: WorklistModeCounts,
    worklist_rule_attempt_pops_by_mode: WorklistModeCounts,
    worklist_child_descents_by_mode: WorklistModeCounts,
    rule_attempts_by_priority: BTreeMap<u16, usize>,
    rule_attempts_by_rule: BTreeMap<String, usize>,
    rewrites_by_rule: BTreeMap<String, usize>,
    side_effect_rewrites_by_rule: BTreeMap<String, usize>,
}

#[derive(Default, Debug, PartialEq, Eq)]
enum DirtyTraceDestination {
    #[default]
    Stderr,
    File(PathBuf),
    Directory(PathBuf),
}

impl DirtyTrace {
    fn from_env() -> Self {
        let Some(destination) = std::env::var_os("CONJURE_DIRTY_TRACE") else {
            return Self::default();
        };

        Self {
            enabled: true,
            destination: dirty_trace_destination_from_env_value(destination),
            ..Self::default()
        }
    }

    fn record_rewrite(&mut self, rule_name: &str, side_effects: bool) {
        if !self.enabled {
            return;
        }
        self.rewrites += 1;
        *self
            .rewrites_by_rule
            .entry(rule_name.to_owned())
            .or_default() += 1;
        if side_effects {
            *self
                .side_effect_rewrites_by_rule
                .entry(rule_name.to_owned())
                .or_default() += 1;
        }
    }

    fn record_side_effect_kept_in_arena(&mut self) {
        if !self.enabled {
            return;
        }
        self.side_effects_kept_in_arena += 1;
    }

    fn record_rule_attempt(&mut self, priority: u16, rule_name: &str) {
        self.rule_attempts += 1;
        if !self.enabled {
            return;
        }
        *self.rule_attempts_by_priority.entry(priority).or_default() += 1;
        *self
            .rule_attempts_by_rule
            .entry(rule_name.to_owned())
            .or_default() += 1;
    }

    fn record_worklist_enqueue(&mut self, mode: ScheduledMode) {
        if !self.enabled {
            return;
        }
        self.worklist_enqueues += 1;
        self.worklist_enqueues_by_mode.increment(mode);
    }

    fn record_worklist_pop(&mut self, mode: ScheduledMode) {
        if !self.enabled {
            return;
        }
        self.worklist_pops += 1;
        self.worklist_pops_by_mode.increment(mode);
    }

    fn record_worklist_stale_pop(&mut self, mode: ScheduledMode, reason: WorklistStaleReason) {
        if !self.enabled {
            return;
        }
        self.worklist_stale_pops += 1;
        self.worklist_stale_pops_by_mode.increment(mode);
        self.worklist_stale_pops_by_reason.increment(reason, mode);
    }

    fn record_worklist_no_candidate_pop(&mut self, mode: ScheduledMode) {
        if !self.enabled {
            return;
        }
        self.worklist_no_candidate_pops_by_mode.increment(mode);
    }

    fn record_worklist_rule_attempt_pop(&mut self, mode: ScheduledMode) {
        if !self.enabled {
            return;
        }
        self.worklist_rule_attempt_pops_by_mode.increment(mode);
    }

    fn record_worklist_child_descent(&mut self, mode: ScheduledMode, children: usize) {
        if !self.enabled {
            return;
        }
        self.worklist_child_descents_by_mode.add(mode, children);
    }

    fn finish(&self, stats: &RewriterStats) {
        if !self.enabled {
            return;
        }

        let mut output = String::new();
        writeln!(output, "[dirty-trace] passes={}", self.passes).unwrap();
        writeln!(
            output,
            "[dirty-trace] priority_scans={}",
            self.priority_scans
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] expression_visits={}",
            self.expression_visits
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] attempted_expressions={}",
            self.attempted_expressions
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] rule_attempts_counted={}",
            self.rule_attempts
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] stats_rule_attempts={}",
            stats.rewriter_rule_application_attempts.unwrap_or(0)
        )
        .unwrap();
        writeln!(output, "[dirty-trace] rewrites={}", self.rewrites).unwrap();
        writeln!(
            output,
            "[dirty-trace] value_letting_rewrites={}",
            self.value_letting_rewrites
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] side_effects_kept_in_arena={}",
            self.side_effects_kept_in_arena
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] replacement_subtree_clears={}",
            self.replacement_subtree_clears
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] rule_attempts_by_priority={:?}",
            self.rule_attempts_by_priority
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] rule_attempts_by_rule={:?}",
            self.rule_attempts_by_rule
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] rewrites_by_rule={:?}",
            self.rewrites_by_rule
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] side_effect_rewrites_by_rule={:?}",
            self.side_effect_rewrites_by_rule
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_enqueues={}",
            self.worklist_enqueues
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_enqueues_by_mode={:?}",
            self.worklist_enqueues_by_mode
        )
        .unwrap();
        writeln!(output, "[dirty-trace] worklist_pops={}", self.worklist_pops).unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_pops_by_mode={:?}",
            self.worklist_pops_by_mode
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_stale_pops={}",
            self.worklist_stale_pops
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_stale_pops_by_mode={:?}",
            self.worklist_stale_pops_by_mode
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_stale_pops_by_reason={:?}",
            self.worklist_stale_pops_by_reason
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_no_candidate_pops_by_mode={:?}",
            self.worklist_no_candidate_pops_by_mode
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_rule_attempt_pops_by_mode={:?}",
            self.worklist_rule_attempt_pops_by_mode
        )
        .unwrap();
        writeln!(
            output,
            "[dirty-trace] worklist_child_descents_by_mode={:?}",
            self.worklist_child_descents_by_mode
        )
        .unwrap();

        self.write_output(&output);
    }

    fn write_output(&self, output: &str) {
        let path = match &self.destination {
            DirtyTraceDestination::Stderr => {
                eprint!("{output}");
                return;
            }
            DirtyTraceDestination::File(path) => path.clone(),
            DirtyTraceDestination::Directory(directory) => directory.join(format!(
                "dirty-trace-{}.txt",
                current_test_name_for_dirty_trace()
            )),
        };

        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            && let Err(error) = fs::create_dir_all(parent)
        {
            eprintln!(
                "[dirty-trace] failed to create trace directory {}: {error}",
                parent.display()
            );
            eprint!("{output}");
            return;
        }

        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(output.as_bytes()) {
                    eprintln!(
                        "[dirty-trace] failed to write trace file {}: {error}",
                        path.display()
                    );
                    eprint!("{output}");
                }
            }
            Err(error) => {
                eprintln!(
                    "[dirty-trace] failed to open trace file {}: {error}",
                    path.display()
                );
                eprint!("{output}");
            }
        }
    }
}

fn dirty_trace_destination_from_env_value(
    destination: std::ffi::OsString,
) -> DirtyTraceDestination {
    if destination.is_empty()
        || destination == "1"
        || destination
            .to_str()
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
        return DirtyTraceDestination::Stderr;
    }

    let path = PathBuf::from(destination);
    if path.is_file() {
        return DirtyTraceDestination::File(path);
    }

    // Treat bare paths as directories to support a single `nextest` run with
    // `CONJURE_DIRTY_TRACE=/abs/trace-dir`; each test then writes its own file.
    // Explicit file output remains available for paths that look like filenames.
    if path.is_dir() || path.extension().is_none() {
        DirtyTraceDestination::Directory(path)
    } else {
        DirtyTraceDestination::File(path)
    }
}

fn current_test_name_for_dirty_trace() -> String {
    let current_thread = std::thread::current();
    let name = current_thread
        .name()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("pid-{}", std::process::id()));
    sanitize_dirty_trace_filename(&name)
}

fn sanitize_dirty_trace_filename(name: &str) -> String {
    let sanitized = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();

    let sanitized = sanitized.trim_matches('-');
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized.to_string()
    }
}

#[derive(Clone)]
struct RuleGroup<'a> {
    priority: u16,
    rules: Vec<RuleData<'a>>,
    /// Indexed by discriminant id for O(1) lookup of simple variant prefilters.
    rules_by_discriminant: Vec<Option<Vec<RuleData<'a>>>>,
    universal_rules: Vec<RuleData<'a>>,
    has_non_discriminant_filters: bool,
}

enum CandidateRules<'group, 'rules> {
    Slice(std::slice::Iter<'group, RuleData<'rules>>),
    Filtered {
        iter: std::slice::Iter<'group, RuleData<'rules>>,
        expr: &'group Expr,
        arena_node: Option<(&'group ExpressionArena, ExpressionNodeId)>,
        include_universal: bool,
    },
}

impl<'group, 'rules> Iterator for CandidateRules<'group, 'rules> {
    type Item = &'group RuleData<'rules>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            CandidateRules::Slice(iter) => iter.next(),
            CandidateRules::Filtered {
                iter,
                expr,
                arena_node,
                include_universal,
            } => loop {
                let rule_data = iter.next()?;
                if rule_matches_specific_prefilter(rule_data, expr, *arena_node)
                    || (*include_universal && rule_is_universal(rule_data))
                {
                    return Some(rule_data);
                }
            },
        }
    }
}

impl<'a> RuleGroup<'a> {
    fn new(priority: u16, rules: Vec<RuleData<'a>>) -> Self {
        let discriminants = rules
            .iter()
            .filter_map(|rd| rd.rule.prefilters)
            .flatten()
            .filter_map(|prefilter| match prefilter {
                RulePrefilter::Variant(discriminant) => Some(*discriminant),
                RulePrefilter::Child { .. }
                | RulePrefilter::VariantChild { .. }
                | RulePrefilter::Atom(_)
                | RulePrefilter::ChildAtom(_) => None,
            })
            .collect_vec();

        let mut rules_by_discriminant = Vec::new();
        if let Some(max_discriminant) = discriminants.iter().copied().max() {
            rules_by_discriminant.resize_with(max_discriminant + 1, || None);
        }

        let target_discriminants = discriminants.into_iter().unique().collect_vec();

        for &discriminant in &target_discriminants {
            rules_by_discriminant[discriminant] = Some(
                rules
                    .iter()
                    .filter(|rd| {
                        rule_is_universal(rd) || rule_matches_self_discriminant(rd, discriminant)
                    })
                    .cloned()
                    .collect(),
            );
        }

        let universal_rules: Vec<RuleData<'a>> = rules
            .iter()
            .filter(|rd| rule_is_universal(rd))
            .cloned()
            .collect();
        let has_non_discriminant_filters = rules.iter().any(|rd| {
            rd.rule.prefilters.is_some_and(|prefilters| {
                prefilters
                    .iter()
                    .any(|prefilter| !matches!(prefilter, RulePrefilter::Variant(_)))
            })
        });
        Self {
            priority,
            rules,
            rules_by_discriminant,
            universal_rules,
            has_non_discriminant_filters,
        }
    }

    fn candidates<'group>(
        &'group self,
        config: RewriteConfig,
        expr: &'group Expr,
    ) -> CandidateRules<'group, 'a> {
        self.candidates_with_arena(config, expr, None)
    }

    fn candidates_at_node<'group>(
        &'group self,
        config: RewriteConfig,
        arena: &'group ExpressionArena,
        node_id: ExpressionNodeId,
    ) -> CandidateRules<'group, 'a> {
        self.candidates_with_arena(config, arena.expression(node_id), Some((arena, node_id)))
    }

    fn candidates_with_arena<'group>(
        &'group self,
        config: RewriteConfig,
        expr: &'group Expr,
        arena_node: Option<(&'group ExpressionArena, ExpressionNodeId)>,
    ) -> CandidateRules<'group, 'a> {
        if !config.prefilter {
            return CandidateRules::Slice(self.rules.iter());
        }

        if self.has_non_discriminant_filters {
            // Always keep universal rules eligible. A matching child/atom
            // prefilter on a sibling rule does not mean universals are
            // inapplicable — suppressing them here previously skipped
            // `matrix_to_list` on `SafeIndex` when `matrix_ref_to_atom` matched
            // `* / Atomic` (permMultElementId).
            return CandidateRules::Filtered {
                iter: self.rules.iter(),
                expr,
                arena_node,
                include_universal: true,
            };
        }

        let discriminant = discriminant_from_value(expr);
        CandidateRules::Slice(
            self.rules_by_discriminant
                .get(discriminant)
                .and_then(Option::as_deref)
                .unwrap_or(&self.universal_rules)
                .iter(),
        )
    }

    #[cfg(test)]
    fn has_candidates(&self, config: RewriteConfig, expr: &Expr) -> bool {
        self.has_candidates_with_arena(config, expr, None)
    }

    fn has_candidates_at_node(
        &self,
        config: RewriteConfig,
        arena: &ExpressionArena,
        node_id: ExpressionNodeId,
    ) -> bool {
        self.has_candidates_with_arena(config, arena.expression(node_id), Some((arena, node_id)))
    }

    fn has_candidates_with_arena(
        &self,
        config: RewriteConfig,
        expr: &Expr,
        arena_node: Option<(&ExpressionArena, ExpressionNodeId)>,
    ) -> bool {
        if !config.prefilter {
            return !self.rules.is_empty();
        }

        if self.has_non_discriminant_filters {
            return !self.universal_rules.is_empty()
                || self
                    .rules
                    .iter()
                    .any(|rule_data| rule_matches_specific_prefilter(rule_data, expr, arena_node));
        }

        let discriminant = discriminant_from_value(expr);
        !self
            .rules_by_discriminant
            .get(discriminant)
            .and_then(Option::as_deref)
            .unwrap_or(&self.universal_rules)
            .is_empty()
    }
}

#[derive(Clone, Debug)]
enum RewriteSurfaceKind {
    Root,
    ValueLetting { name: Name },
}

struct RewriteSurface {
    kind: RewriteSurfaceKind,
    arena: ExpressionArena,
    active: bool,
}

impl RewriteSurface {
    fn root(arena: ExpressionArena) -> Self {
        Self {
            kind: RewriteSurfaceKind::Root,
            arena,
            active: true,
        }
    }

    fn value_letting(name: Name, expr: Expr) -> Self {
        Self {
            kind: RewriteSurfaceKind::ValueLetting { name },
            arena: ExpressionArena::from_root(expr),
            active: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ScheduledNode {
    surface: usize,
    node_id: ExpressionNodeId,
    generation: u32,
    mode: ScheduledMode,
    depth: usize,
    sequence: u64,
}

impl PartialEq for ScheduledNode {
    fn eq(&self, other: &Self) -> bool {
        self.depth == other.depth && self.sequence == other.sequence
    }
}

impl Eq for ScheduledNode {}

impl PartialOrd for ScheduledNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScheduledNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .depth
            .cmp(&self.depth)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ScheduledKey {
    level: usize,
    surface: usize,
    node_id: ExpressionNodeId,
    generation: u32,
}

/// Which rule levels can match the subtree rooted at one arena node.
///
/// `known_levels` marks the levels already decided for this node's current generation;
/// `candidate_levels` holds the answer for those. A stale generation resets both.
#[derive(Clone, Copy, Debug, Default)]
struct NodeSubtreeCandidateCache {
    generation: u32,
    generation_valid: bool,
    known_levels: u128,
    candidate_levels: u128,
}

/// Identifies one failed application of a rule whose applicability depends only on symbols.
///
/// `rule` is the address of the `&'static Rule` that failed, which identifies it exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FailedSymbolRuleKey {
    surface: usize,
    node_id: ExpressionNodeId,
    rule: usize,
}

#[derive(Clone, Copy)]
struct WorklistSchedulingContext<'arena, 'groups, 'rules> {
    arena: &'arena ExpressionArena,
    surface: usize,
    rule_groups: &'groups [RuleGroup<'rules>],
    config: RewriteConfig,
}

impl<'arena, 'groups, 'rules> WorklistSchedulingContext<'arena, 'groups, 'rules> {
    fn new(
        arena: &'arena ExpressionArena,
        surface: usize,
        rule_groups: &'groups [RuleGroup<'rules>],
        config: RewriteConfig,
    ) -> Self {
        Self {
            arena,
            surface,
            rule_groups,
            config,
        }
    }
}

struct WorklistScheduler {
    // Candidate-level skipping can enqueue a descendant into a future rule level before an
    // ancestor reaches that same level. Each level is therefore ordered by depth, then insertion
    // sequence, so the semantic invariant "try an expression before its descendants at the same
    // priority" does not depend on enqueue timing.
    queues_by_level: Vec<BinaryHeap<ScheduledNode>>,
    scheduled: HashMap<ScheduledKey, ScheduledMode>,
    /// Per-surface, per-arena-slot cache of the rule levels that can match a subtree.
    ///
    /// Arena node ids are dense indices, so a flat cache avoids hashing a `(surface, node,
    /// level, generation)` tuple for every worklist descent. A `u128` covers the current 58 rule
    /// levels; levels beyond that remain correct and simply run uncached.
    subtree_candidate_cache: Vec<Vec<NodeSubtreeCandidateCache>>,
    /// Failed applications whose applicability depends only on the symbol table, keyed by the
    /// symbol-table revision at which they were attempted.
    failed_symbol_rules: HashMap<FailedSymbolRuleKey, u64>,
    /// Arena nodes containing direct references, indexed by declaration name.
    ///
    /// Replacement appends fresh arena slots, so old entries can remain and are validated lazily
    /// at invalidation time. This avoids rescanning every expression surface after each
    /// representation effect.
    reference_nodes_by_name: HashMap<Name, HashSet<(usize, ExpressionNodeId)>>,
    symbol_revision: u64,
    next_sequence: u64,
}

/// Ancestors waiting for an evaluator pass, held until the worklist runs out of rule work.
///
/// A rewrite normalises its own replacement subtree straight away and records its ancestors here.
/// Because the same ancestor is only recorded once, a wide `and`/`or`/arithmetic node gets one
/// evaluator pass after all its changed children are done, instead of one per child.
#[derive(Default)]
struct DeferredEvaluatorWork {
    nodes: HashSet<(usize, ExpressionNodeId)>,
}

impl DeferredEvaluatorWork {
    fn defer_ancestors(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
    ) {
        let mut current = arena.parent(node_id);
        while let Some(current_id) = current {
            self.nodes.insert((surface, current_id));
            current = arena.parent(current_id);
        }
    }

    fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// Ancestors waiting to have their rules re-checked, held until the worklist is about to move on
/// to a lower priority (or emptied straight away after a change to the model).
///
/// Rewriting a child can make a higher-priority rule apply to an expression enclosing it, so those
/// ancestors have to be re-checked before any lower-priority work runs. Collecting them up while
/// the current priority finishes means a shared wide root is visited once per priority instead of
/// once per child -- the shape unrolling a comprehension produces.
#[derive(Default)]
struct DeferredAncestorRuleWork {
    nodes: HashSet<(usize, ExpressionNodeId)>,
    postponed: Vec<(usize, usize, ExpressionNodeId, ScheduledMode)>,
    flush_after_level: Option<usize>,
}

impl DeferredAncestorRuleWork {
    fn defer_ancestors(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        rewrite_level: usize,
    ) {
        self.flush_after_level = Some(
            self.flush_after_level
                .map_or(rewrite_level, |level| level.min(rewrite_level)),
        );

        let mut current = arena.parent(node_id);
        while let Some(current_id) = current {
            self.nodes.insert((surface, current_id));
            current = arena.parent(current_id);
        }
    }

    fn should_flush_before(&self, next_level: Option<usize>) -> bool {
        let Some(flush_after_level) = self.flush_after_level else {
            return false;
        };
        next_level.is_none_or(|level| level > flush_after_level)
    }

    fn contains(&self, surface: usize, node_id: ExpressionNodeId) -> bool {
        self.nodes.contains(&(surface, node_id))
    }

    fn postpone(&mut self, item: (usize, usize, ExpressionNodeId, ScheduledMode)) {
        self.postponed.push(item);
    }

    /// Brings just the enclosing expressions of a rewrite up to date, stopping short of the root.
    ///
    /// Choosing a representation can change which rule should win for a sibling in the same
    /// comparison, so the expressions around it cannot wait. The surface root is left in the
    /// batch on purpose: rebuilding its long list of constraints every time an auxiliary appears
    /// costs time proportional to the whole model, once per auxiliary.
    fn flush_effect_path_before_root(
        &mut self,
        scheduler: &mut WorklistScheduler,
        surfaces: &mut [RewriteSurface],
        deferred_evaluators: &mut DeferredEvaluatorWork,
        surface: usize,
        node_id: ExpressionNodeId,
        dirty_trace: &mut DirtyTrace,
    ) {
        let Some(rewrite_surface) = surfaces.get(surface) else {
            return;
        };
        let root = rewrite_surface.arena.root();
        let mut path = Vec::new();
        let mut current = rewrite_surface.arena.parent(node_id);
        while let Some(current_id) = current {
            if current_id == root {
                break;
            }
            path.push(current_id);
            current = rewrite_surface.arena.parent(current_id);
        }

        // A pure rewrite in a sibling may still be waiting for the batch.
        // Rebuilding the common parent from that stale sibling and taking
        // the parent out of the batch would lose the earlier rewrite.
        if self.nodes.len() > path.len() + 1
            && let Some(&top) = path.last()
        {
            let arena = &rewrite_surface.arena;
            let mut pending = vec![top];
            path.clear();
            while let Some(id) = pending.pop() {
                path.push(id);
                pending.extend(
                    arena
                        .children(id)
                        .iter()
                        .copied()
                        .filter(|child| self.nodes.contains(&(surface, *child))),
                );
            }
            path.reverse();
        }

        for ancestor in path {
            self.nodes.remove(&(surface, ancestor));
            let Some(rewrite_surface) = surfaces.get_mut(surface) else {
                continue;
            };
            if !rewrite_surface.active || !rewrite_surface.arena.is_reachable(ancestor) {
                continue;
            }

            rewrite_surface
                .arena
                .rebuild_payload_from_children(ancestor);
            let evaluator_changed = if matches!(rewrite_surface.kind, RewriteSurfaceKind::Root) {
                deferred_evaluators.nodes.remove(&(surface, ancestor));
                normalise_evaluator_node_to_fixpoint_without_ancestor_sync(
                    &mut rewrite_surface.arena,
                    ancestor,
                    dirty_trace,
                )
            } else {
                false
            };

            if evaluator_changed {
                scheduler.index_subtree_references(&rewrite_surface.arena, surface, ancestor);
                scheduler.enqueue_subtree(
                    &rewrite_surface.arena,
                    surface,
                    ancestor,
                    Some(dirty_trace),
                );
            } else {
                scheduler.enqueue_node_at_level(
                    &rewrite_surface.arena,
                    surface,
                    ancestor,
                    0,
                    ScheduledMode::CheckNode,
                    Some(dirty_trace),
                );
            }
        }
    }

    fn flush(
        &mut self,
        scheduler: &mut WorklistScheduler,
        surfaces: &mut [RewriteSurface],
        deferred_evaluators: &mut DeferredEvaluatorWork,
        dirty_trace: &mut DirtyTrace,
    ) {
        let nodes = deferred_nodes_in_bottom_up_order(std::mem::take(&mut self.nodes), surfaces);
        let postponed = std::mem::take(&mut self.postponed);
        self.flush_after_level = None;

        // Expressions above a changed child are left alone while the priority finishes, so
        // anything already queued against them stays valid. Rebuild deepest first, once each, so
        // every ancestor sees up-to-date children. Ancestors on the root surface also get the
        // evaluator here, so a parent sees an already-normalised child and the path above a
        // rewrite is copied once per batch instead of once per rewrite.
        let mut evaluator_changed = HashSet::new();
        for &(surface, node_id, _) in &nodes {
            let Some(rewrite_surface) = surfaces.get_mut(surface) else {
                continue;
            };
            if !rewrite_surface.active || !rewrite_surface.arena.is_reachable(node_id) {
                continue;
            }
            rewrite_surface.arena.rebuild_payload_from_children(node_id);

            if matches!(rewrite_surface.kind, RewriteSurfaceKind::Root) {
                deferred_evaluators.nodes.remove(&(surface, node_id));
                if node_id != rewrite_surface.arena.root()
                    && normalise_evaluator_node_to_fixpoint_without_ancestor_sync(
                        &mut rewrite_surface.arena,
                        node_id,
                        dirty_trace,
                    )
                {
                    evaluator_changed.insert((surface, node_id));
                }
            }
        }

        for (surface, node_id, _) in nodes {
            let Some(rewrite_surface) = surfaces.get(surface) else {
                continue;
            };
            if !rewrite_surface.active || !rewrite_surface.arena.is_reachable(node_id) {
                continue;
            }
            if evaluator_changed.contains(&(surface, node_id)) {
                scheduler.index_subtree_references(&rewrite_surface.arena, surface, node_id);
                scheduler.enqueue_subtree(
                    &rewrite_surface.arena,
                    surface,
                    node_id,
                    Some(dirty_trace),
                );
            } else {
                scheduler.enqueue_node_at_level(
                    &rewrite_surface.arena,
                    surface,
                    node_id,
                    0,
                    ScheduledMode::CheckNode,
                    Some(dirty_trace),
                );
            }
        }

        // An item taken off the queue while its ancestors were still out of date must not be
        // dropped. Put it back now that they are rebuilt, so descendants it had not reached yet
        // -- new top-level constraints in particular -- still get visited.
        for (level, surface, node_id, mode) in postponed {
            let Some(rewrite_surface) = surfaces.get(surface) else {
                continue;
            };
            if !rewrite_surface.active || !rewrite_surface.arena.is_reachable(node_id) {
                continue;
            }
            scheduler.enqueue_node_at_level(
                &rewrite_surface.arena,
                surface,
                node_id,
                level,
                mode,
                Some(dirty_trace),
            );
        }
    }
}

impl WorklistScheduler {
    fn empty(rule_groups: &[RuleGroup<'_>]) -> Self {
        Self {
            queues_by_level: vec![BinaryHeap::new(); rule_groups.len()],
            scheduled: HashMap::new(),
            subtree_candidate_cache: Vec::new(),
            failed_symbol_rules: HashMap::new(),
            reference_nodes_by_name: HashMap::new(),
            symbol_revision: 0,
            next_sequence: 0,
        }
    }

    fn new(
        surfaces: &[RewriteSurface],
        rule_groups: &[RuleGroup<'_>],
        config: RewriteConfig,
    ) -> Self {
        let mut scheduler = Self::empty(rule_groups);
        for surface in 0..surfaces.len() {
            scheduler.enqueue_surface(surfaces, surface, rule_groups, config, None);
        }
        scheduler
    }

    fn enqueue_surface(
        &mut self,
        surfaces: &[RewriteSurface],
        surface: usize,
        _rule_groups: &[RuleGroup<'_>],
        _config: RewriteConfig,
        dirty_trace: Option<&mut DirtyTrace>,
    ) {
        let Some(rewrite_surface) = surfaces.get(surface) else {
            return;
        };
        if !rewrite_surface.active {
            return;
        }

        self.index_subtree_references(
            &rewrite_surface.arena,
            surface,
            rewrite_surface.arena.root(),
        );
        self.enqueue_subtree(
            &rewrite_surface.arena,
            surface,
            rewrite_surface.arena.root(),
            dirty_trace,
        );
    }

    fn index_subtree_references(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        subtree_root: ExpressionNodeId,
    ) {
        for node_id in rewriter_reachable_subtree_ids(arena, subtree_root) {
            let Expr::Atomic(_, Atom::Reference(reference)) = arena.expression(node_id) else {
                continue;
            };
            self.reference_nodes_by_name
                .entry(reference.name().clone())
                .or_default()
                .insert((surface, node_id));
        }
    }

    fn should_attempt_rule(
        &self,
        surface: usize,
        node_id: ExpressionNodeId,
        rule_data: &RuleData<'_>,
    ) -> bool {
        if rule_data.rule.failure_invalidation != RuleFailureInvalidation::SymbolsOnly {
            return true;
        }

        self.failed_symbol_rules.get(&FailedSymbolRuleKey {
            surface,
            node_id,
            rule: rule_data.rule as *const _ as usize,
        }) != Some(&self.symbol_revision)
    }

    fn record_rule_failure(
        &mut self,
        surface: usize,
        node_id: ExpressionNodeId,
        rule_data: &RuleData<'_>,
    ) {
        if rule_data.rule.failure_invalidation == RuleFailureInvalidation::SymbolsOnly {
            self.failed_symbol_rules.insert(
                FailedSymbolRuleKey {
                    surface,
                    node_id,
                    rule: rule_data.rule as *const _ as usize,
                },
                self.symbol_revision,
            );
        }
    }

    fn invalidate_symbol_rule_failures(&mut self) {
        let (next_revision, overflowed) = self.symbol_revision.overflowing_add(1);
        self.symbol_revision = next_revision;
        if overflowed {
            self.failed_symbol_rules.clear();
        }
    }

    fn enqueue_subtree(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        dirty_trace: Option<&mut DirtyTrace>,
    ) {
        self.enqueue_node_at_level(
            arena,
            surface,
            node_id,
            0,
            ScheduledMode::TraverseSubtreeRoot,
            dirty_trace,
        );
    }

    #[cfg(test)]
    fn enqueue_node_and_ancestors(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        dirty_trace: &mut DirtyTrace,
    ) {
        let mut chain = Vec::new();
        let mut current = Some(node_id);
        while let Some(current_id) = current {
            chain.push(current_id);
            current = arena.parent(current_id);
        }

        for current_id in chain.into_iter().rev() {
            self.enqueue_node_at_level(
                arena,
                surface,
                current_id,
                0,
                ScheduledMode::CheckNode,
                Some(dirty_trace),
            );
        }
    }

    fn enqueue_children_at_level(
        &mut self,
        context: WorklistSchedulingContext<'_, '_, '_>,
        node_id: ExpressionNodeId,
        level: usize,
        mut dirty_trace: Option<&mut DirtyTrace>,
    ) -> usize {
        if matches!(context.arena.expression(node_id), Expr::Comprehension(_, _)) {
            return 0;
        }

        let mut child_count = 0;
        for &child_id in context.arena.children(node_id) {
            if !self.subtree_has_candidates_at_level(
                context.arena,
                context.surface,
                child_id,
                level,
                context.rule_groups,
                context.config,
            ) {
                continue;
            }
            child_count += 1;
            self.enqueue_node_at_level(
                context.arena,
                context.surface,
                child_id,
                level,
                ScheduledMode::TraverseSubtreeDescendant,
                dirty_trace.as_deref_mut(),
            );
        }
        child_count
    }

    fn enqueue_node_at_level(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        level: usize,
        mode: ScheduledMode,
        mut dirty_trace: Option<&mut DirtyTrace>,
    ) {
        if level >= self.queues_by_level.len() {
            return;
        }
        if !arena.is_reachable(node_id) {
            return;
        }

        let scheduled = ScheduledNode {
            surface,
            node_id,
            generation: arena.generation(node_id),
            mode,
            depth: arena.depth(node_id),
            sequence: self.next_sequence,
        };
        self.next_sequence += 1;
        let key = ScheduledKey {
            level,
            surface,
            node_id,
            generation: scheduled.generation,
        };
        match self.scheduled.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(mode);
                self.queues_by_level[level].push(scheduled);
                if let Some(trace) = dirty_trace.as_deref_mut() {
                    trace.record_worklist_enqueue(mode);
                }
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if !entry.get().includes(mode) {
                    entry.insert(mode);
                    self.queues_by_level[level].push(scheduled);
                    if let Some(trace) = dirty_trace {
                        trace.record_worklist_enqueue(mode);
                    }
                }
            }
        }
    }

    fn enqueue_after_no_rewrite(
        &mut self,
        context: WorklistSchedulingContext<'_, '_, '_>,
        node_id: ExpressionNodeId,
        level: usize,
        next_self_level: usize,
        mode: ScheduledMode,
        mut dirty_trace: Option<&mut DirtyTrace>,
    ) {
        if mode.descends_on_failure() {
            let child_count =
                self.enqueue_children_at_level(context, node_id, level, dirty_trace.as_deref_mut());
            if let Some(trace) = dirty_trace.as_deref_mut() {
                trace.record_worklist_child_descent(mode, child_count);
            }
        }

        let Some(next_self_mode) = mode.next_self_mode() else {
            return;
        };
        // Descendants reached while traversing the current level do not eagerly advance to
        // future levels. The traversal root advances and rediscovers descendants only after it
        // survives that future level, avoiding stale descendant work when an ancestor rewrites.
        let next_self_level = if mode.advances_as_subtree() {
            self.next_subtree_candidate_level(
                context.arena,
                context.surface,
                node_id,
                next_self_level,
                context.rule_groups,
                context.config,
            )
        } else {
            next_worklist_candidate_level(
                context.arena,
                node_id,
                next_self_level,
                context.rule_groups,
                context.config,
            )
        };
        self.enqueue_node_at_level(
            context.arena,
            context.surface,
            node_id,
            next_self_level,
            next_self_mode,
            dirty_trace,
        );
    }

    fn pop_next(
        &mut self,
        surfaces: &[RewriteSurface],
        rule_groups: &[RuleGroup<'_>],
        config: RewriteConfig,
        dirty_trace: &mut DirtyTrace,
    ) -> Option<(usize, usize, ExpressionNodeId, ScheduledMode)> {
        for level in 0..self.queues_by_level.len() {
            while let Some(scheduled) = self.queues_by_level[level].pop() {
                let key = ScheduledKey {
                    level,
                    surface: scheduled.surface,
                    node_id: scheduled.node_id,
                    generation: scheduled.generation,
                };
                if self.scheduled.get(&key).copied() != Some(scheduled.mode) {
                    dirty_trace.record_worklist_stale_pop(
                        scheduled.mode,
                        WorklistStaleReason::ModeMismatch,
                    );
                    continue;
                }
                self.scheduled.remove(&key);

                let Some(surface) = surfaces.get(scheduled.surface) else {
                    dirty_trace.record_worklist_stale_pop(
                        scheduled.mode,
                        WorklistStaleReason::MissingSurface,
                    );
                    continue;
                };
                if !surface.active {
                    dirty_trace.record_worklist_stale_pop(
                        scheduled.mode,
                        WorklistStaleReason::InactiveSurface,
                    );
                    continue;
                }
                let arena = &surface.arena;
                if !arena.is_reachable(scheduled.node_id) {
                    dirty_trace.record_worklist_stale_pop(
                        scheduled.mode,
                        WorklistStaleReason::UnreachableNode,
                    );
                    continue;
                }
                if arena.generation(scheduled.node_id) != scheduled.generation {
                    dirty_trace.record_worklist_stale_pop(
                        scheduled.mode,
                        WorklistStaleReason::GenerationMismatch,
                    );
                    if scheduled.mode.advances_as_subtree() {
                        // A descendant rewrite updates ancestor generations. Refreshing the
                        // traversal root preserves its job of carrying still-unseen sibling
                        // descendants to later rule levels.
                        let refresh_level = self.next_subtree_candidate_level(
                            arena,
                            scheduled.surface,
                            scheduled.node_id,
                            level,
                            rule_groups,
                            config,
                        );
                        self.enqueue_node_at_level(
                            arena,
                            scheduled.surface,
                            scheduled.node_id,
                            refresh_level,
                            scheduled.mode,
                            Some(dirty_trace),
                        );
                    }
                    continue;
                }

                dirty_trace.record_worklist_pop(scheduled.mode);
                return Some((level, scheduled.surface, scheduled.node_id, scheduled.mode));
            }
        }

        None
    }

    fn next_subtree_candidate_level(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        start_level: usize,
        rule_groups: &[RuleGroup<'_>],
        config: RewriteConfig,
    ) -> usize {
        if start_level >= rule_groups.len() || !arena.is_reachable(node_id) {
            return rule_groups.len();
        }

        (start_level..rule_groups.len())
            .find(|&level| {
                self.subtree_has_candidates_at_level(
                    arena,
                    surface,
                    node_id,
                    level,
                    rule_groups,
                    config,
                )
            })
            .unwrap_or(rule_groups.len())
    }

    fn subtree_has_candidates_at_level(
        &mut self,
        arena: &ExpressionArena,
        surface: usize,
        node_id: ExpressionNodeId,
        level: usize,
        rule_groups: &[RuleGroup<'_>],
        config: RewriteConfig,
    ) -> bool {
        if level >= rule_groups.len() || !arena.is_reachable(node_id) {
            return false;
        }

        let cache_bit = 1u128.checked_shl(level as u32);
        if let Some(bit) = cache_bit {
            if self.subtree_candidate_cache.len() <= surface {
                self.subtree_candidate_cache
                    .resize_with(surface + 1, Vec::new);
            }
            let surface_cache = &mut self.subtree_candidate_cache[surface];
            if surface_cache.len() <= node_id.index() {
                surface_cache.resize(node_id.index() + 1, NodeSubtreeCandidateCache::default());
            }
            let entry = &mut surface_cache[node_id.index()];
            let generation = arena.generation(node_id);
            if !entry.generation_valid || entry.generation != generation {
                *entry = NodeSubtreeCandidateCache {
                    generation,
                    generation_valid: true,
                    ..NodeSubtreeCandidateCache::default()
                };
            }
            if entry.known_levels & bit != 0 {
                return entry.candidate_levels & bit != 0;
            }
        }

        let rule_group = &rule_groups[level];
        let has_candidates = rule_group.has_candidates_at_node(config, arena, node_id)
            || (!matches!(arena.expression(node_id), Expr::Comprehension(_, _))
                && arena.children(node_id).iter().any(|&child_id| {
                    self.subtree_has_candidates_at_level(
                        arena,
                        surface,
                        child_id,
                        level,
                        rule_groups,
                        config,
                    )
                }));

        if let Some(bit) = cache_bit {
            let entry = &mut self.subtree_candidate_cache[surface][node_id.index()];
            entry.known_levels |= bit;
            if has_candidates {
                entry.candidate_levels |= bit;
            }
        }
        has_candidates
    }
}

fn next_worklist_candidate_level(
    arena: &ExpressionArena,
    node_id: ExpressionNodeId,
    start_level: usize,
    rule_groups: &[RuleGroup<'_>],
    config: RewriteConfig,
) -> usize {
    if start_level >= rule_groups.len() || !arena.is_reachable(node_id) {
        return rule_groups.len();
    }

    rule_groups
        .iter()
        .enumerate()
        .skip(start_level)
        .find_map(|(level, rule_group)| {
            rule_group
                .has_candidates_at_node(config, arena, node_id)
                .then_some(level)
        })
        .unwrap_or(rule_groups.len())
}

struct RuleEffectImpact {
    added_names: Vec<Name>,
    changed_names: Vec<Name>,
    invalidated_reference_names: Vec<Name>,
    has_new_top: bool,
    has_new_sat_decisions: bool,
}

impl RuleEffectImpact {
    fn new(
        effect: &crate::rule_engine::rule::RuleEffect,
        symbols: &crate::ast::SymbolTable,
    ) -> Self {
        let mut changed_names: Vec<_> = effect
            .changed_symbols(symbols)
            .into_iter()
            .map(|(name, _, _)| name)
            .collect();
        for name in effect.updated_declaration_names() {
            if !changed_names.contains(&name) {
                changed_names.push(name);
            }
        }
        let added_names: Vec<_> = effect.added_symbols(symbols).into_iter().collect();
        // A new auxiliary stands in for the declaration it was derived from, so expressions
        // referencing that source have to be reconsidered alongside the ones that changed.
        let mut invalidated_reference_names = changed_names.clone();
        for added_name in &added_names {
            let Some(declaration) = effect.symbols.lookup_local(added_name) else {
                continue;
            };
            let mut seen_sources = HashSet::new();
            let mut source = declaration.source().clone();
            while let Some(source_declaration) = source.take() {
                let source_name = source_declaration.name().clone();
                if !seen_sources.insert(source_name.clone()) {
                    break;
                }
                if !invalidated_reference_names.contains(&source_name) {
                    invalidated_reference_names.push(source_name);
                }
                source.clone_from(&source_declaration.source());
            }
        }

        Self {
            added_names,
            changed_names,
            invalidated_reference_names,
            has_new_top: !effect.new_top.is_empty(),
            has_new_sat_decisions: !effect.new_sat_decisions.is_empty(),
        }
    }

    fn has_model_side_effects(&self) -> bool {
        self.has_new_top || self.has_new_sat_decisions || self.has_symbol_changes()
    }

    fn has_symbol_changes(&self) -> bool {
        !self.added_names.is_empty() || !self.changed_names.is_empty()
    }
}

struct RewritePassContext<'ctx, 'rules, O> {
    rules_grouped: &'ctx Vec<(u16, Vec<RuleData<'rules>>)>,
    bucketed_rules: &'ctx Vec<RuleGroup<'rules>>,
    stats: &'ctx mut RewriterStats,
    dirty_trace: &'ctx mut DirtyTrace,
    config: RewriteConfig,
    attempt_observer: &'ctx mut O,
}

struct TracingObserver<'run> {
    run_start: &'run Instant,
    general_enabled: bool,
    csv_enabled: bool,
}

impl RuleAttemptObserver for TracingObserver<'_> {
    fn attempted(
        &mut self,
        priority: u16,
        rule: &RuleData<'_>,
        expression: &Expr,
        status: RuleAttemptStatus,
    ) {
        let elapsed_s = self.run_start.elapsed().as_secs_f64();

        if self.general_enabled {
            trace!(
                target: "conjure::rule_attempt",
                elapsed_s,
                rule_level = priority,
                rule_name = rule.rule.name,
                rule_set = rule.rule_set.name,
                status = status.as_str(),
                expression = %expression,
                "attempted rule"
            );
        }

        if self.csv_enabled {
            let expression = expression.to_string();
            trace!(
                target: "rule_engine_rule_attempt_trace",
                "{elapsed_s:.3},{priority},{},{},{},{}",
                csv_escape(rule.rule.name),
                csv_escape(rule.rule_set.name),
                status.as_str(),
                csv_escape(&expression),
            );
        }
    }
}

/// True when a domain still needs Essence→Essence' abstract representation
/// (set/tuple/record/…); concrete bool/int and matrices of those do not.
fn domain_needs_abstract_repr(domain: &crate::ast::DomainPtr) -> bool {
    domain_needs_abstract_repr_at(domain, true)
}

/// `is_value` is false for a matrix's index domains, which describe which entries exist rather
/// than a value the solver assigns, and so are never encoded.
fn domain_needs_abstract_repr_at(domain: &crate::ast::DomainPtr, is_value: bool) -> bool {
    use crate::ast::{Domain, GroundDomain, UnresolvedDomain};
    let int_is_abstract = is_value && crate::settings::ints_need_representation();
    match domain.as_ref() {
        Domain::Ground(gd) => match gd.as_ref() {
            GroundDomain::Empty(..) | GroundDomain::Bool => false,
            GroundDomain::Int(_, _) => int_is_abstract,
            // Every matrix has a layout to choose between, so representation selection has work
            // to do whatever the elements are.
            GroundDomain::Matrix(..) => true,
            _ => true,
        },
        Domain::Unresolved(ud) => match ud.as_ref() {
            UnresolvedDomain::Int(..) => int_is_abstract,
            UnresolvedDomain::Matrix(..) => true,
            UnresolvedDomain::Reference(re) => re
                .domain()
                .is_some_and(|d| domain_needs_abstract_repr_at(&d, is_value)),
            _ => true,
        },
    }
}

/// Check for structured literals and generators even when a projection has a
/// scalar result. A top-level existential may introduce an auxiliary find.
/// Comprehensions have their own scope and are leaves of `any_expression`.
fn contains_abstract_literal(expression: &Expr) -> bool {
    use crate::ast::{AbstractLiteral, Literal, comprehension::ComprehensionQualifier as Q};

    expression.any_instantiated_expression(|expr| match expr {
        // Queries can introduce records and variants. No need to open a
        // subproblem just to decide which rules might apply.
        Expr::LettingApplication(_, call) if call.module.is_some() => true,
        // The result and bindings may be structured even when the subject
        // is scalar. Keep the rule which opens their aliases at a use.
        Expr::Match(..) | Expr::IfThenElse(..) => true,
        Expr::AbstractLiteral(_, abs) => !matches!(abs, AbstractLiteral::Matrix(..)),
        Expr::Atomic(_, Atom::Literal(Literal::AbstractLiteral(abs))) => {
            !matches!(abs, AbstractLiteral::Matrix(..))
        }
        Expr::Comprehension(_, comp) => {
            contains_abstract_literal(&comp.return_expression)
                || comp.qualifiers.iter().any(|q| match q {
                    Q::Condition(e) => contains_abstract_literal(e),
                    Q::Letting { ptr } => ptr
                        .as_value_letting()
                        .is_some_and(|e| contains_abstract_literal(&e)),
                    Q::ExpressionGenerator { ptr } => ptr
                        .as_quantified_expr()
                        .is_some_and(|e| contains_abstract_literal(&e)),
                    Q::Generator { ptr } => {
                        ptr.domain().is_some_and(|d| domain_needs_abstract_repr(&d))
                    }
                })
        }
        _ => false,
    })
}

/// Keep representation rules for every expression that can introduce a
/// structured auxiliary, including a scalar objective such as `[(x,y)][i][1]`.
fn model_needs_abstract_repr_rules(model: &Model) -> bool {
    for (_, decl) in model.symbols().iter_local() {
        if matches!(&*decl.kind(), crate::ast::DeclarationKind::Module(_))
            || decl
                .domain()
                .is_some_and(|d| domain_needs_abstract_repr(&d))
            || decl
                .as_value_letting()
                .is_some_and(|e| contains_abstract_literal(&e))
        {
            return true;
        }
    }
    contains_abstract_literal(model.root())
        || model
            .objective
            .as_ref()
            // Normalising even a constant objective can introduce the
            // first integer in a Boolean model.
            .is_some_and(|o| {
                crate::settings::ints_need_representation()
                    || contains_abstract_literal(&o.expression)
            })
        || model
            .dominance
            .as_ref()
            .is_some_and(contains_abstract_literal)
        || model
            .branching
            .iter()
            .flatten()
            .any(contains_abstract_literal)
}

/// Give computed search keys a variable without restricting the visible solutions.
/// `branching on [x[i]] ~~> branching on [k]` where `k = catchUndefined(x[i], default)`.
fn lower_branching(model: &mut Model) -> Result<(), RewriteError> {
    use crate::ast::{GroundDomain, Moo, Reference};
    let Some(items) = model.branching.take() else {
        return Ok(());
    };
    let mut order = Vec::with_capacity(items.len());
    for item in items {
        let value = match item {
            Expr::Atomic(_, Atom::Reference(reference)) => reference.resolve()?.into_expression(),
            _ => item,
        };
        if matches!(&value, Expr::Atomic(_, Atom::Reference(r)) if r.ptr().as_find().is_some()) {
            order.push(value);
            continue;
        }
        let unavailable = || RewriteError::BranchingDomainUnavailable(value.to_string());
        let domain = value
            .domain_of()
            .and_then(|d| d.resolve().ok())
            .ok_or_else(unavailable)?;
        // A key with no defined value cannot distinguish any two assignments.
        if matches!(domain.as_ref(), GroundDomain::Empty(_)) {
            continue;
        }
        if !matches!(
            domain.as_ref(),
            GroundDomain::Int(..)
                | GroundDomain::Bool
                | GroundDomain::EnumeratedType(..)
                | GroundDomain::UnnamedType(..)
        ) || !domain.is_finite()
        {
            return Err(unavailable());
        }
        let default = domain
            .values()
            .ok()
            .and_then(|mut values| values.next())
            .ok_or_else(unavailable)?;
        let key = model.symbols_mut().gen_find_auxiliary(&domain.into());
        let item: Expr = Reference::new(key).into();
        let rhs = if value.is_safe_resolving_lettings() {
            value
        } else {
            Expr::CatchUndefined(Metadata::new(), Moo::new(value), Moo::new(default.into()))
        };
        model.add_constraint(Expr::Eq(
            Metadata::new(),
            Moo::new(item.clone()),
            Moo::new(rhs),
        ));
        order.push(item);
    }
    model.branching = Some(order);
    Ok(())
}

/// Require the right hand side of every source value letting to be defined.
/// Do this before introducing any refinement temporaries. A partial value
/// named by the rewriter still belongs to its original Boolean context.
fn require_defined_lettings(model: &mut Model) {
    // A temporary model for a comprehension shares its local declarations.
    // Their definedness tests already occur as guards in qualifier order.
    if model.symbols().parent().is_some() {
        return;
    }
    let mut checks = Vec::new();
    for (name, decl) in model.symbols().iter_local() {
        if matches!(name, Name::User(_))
            && let crate::ast::DeclarationKind::ValueLetting(value, _) = &*decl.kind()
        {
            value.require_value(&mut checks);
        }
    }
    model.add_constraints(checks);
}

/// Rewrites a model by applying rules in priority order, trying enclosing expressions before their
/// descendants at each priority.
pub fn rewrite_model<'a>(
    model: &Model,
    rule_sets: &Vec<&'a RuleSet<'a>>,
    config: RewriteConfig,
) -> Result<Model, RewriteError> {
    let _uniform_scope = crate::representation::uniform::Scope::new();
    if crate::settings::channelling() == crate::settings::Channelling::Uniform {
        for (_, decl) in model.symbols().iter_local() {
            if let Some(dom) = decl.domain() {
                for (_, state) in decl.reprs().iter() {
                    crate::representation::uniform::check_choice(&dom, state.rule())
                        .map_err(|e| RewriteError::UniformRepresentation(e.to_string()))?;
                    crate::representation::uniform::record_choice(&dom, state.rule());
                }
            }
        }
    }
    set_current_rewriter(Rewriter::Rewrite(config));

    let needs_abstract_repr = model_needs_abstract_repr_rules(model);
    let filtered_rule_sets: Vec<&'a RuleSet<'a>> = if needs_abstract_repr {
        rule_sets.clone()
    } else {
        rule_sets
            .iter()
            .copied()
            .filter(|rs| rs.name != "ReprGeneral" && rs.name != "ReprTuplePacked")
            .collect()
    };

    let rules_grouped = get_rules_grouped(&filtered_rule_sets)
        .unwrap_or_else(|_| bug!("get_rule_priorities() failed!"))
        .into_iter()
        .collect_vec();
    let bucketed_rules = rules_grouped
        .iter()
        .map(|(priority, rules)| RuleGroup::new(*priority, rules.clone()))
        .collect_vec();

    let minion = rule_sets.iter().any(|rules| rules.name == "Minion");
    crate::ast::eval::check_constant_operands(model.root())?;
    if let Some(objective) = &model.objective {
        crate::ast::eval::check_constant_operands(&objective.expression)?;
        if minion
            && matches!(
                objective.expression.try_return_type(),
                Some(crate::ast::ReturnType::Matrix(_))
            )
        {
            return Err(RewriteError::MatrixObjective);
        }
    }
    for (_, decl) in model.symbols().iter_local() {
        if let Some(value) = decl.as_value_letting() {
            crate::ast::eval::check_constant_operands(&value)?;
        }
    }
    let mut model = model.clone();
    require_defined_lettings(&mut model);
    // A computed objective such as x+1 can need the newly established
    // bounds of x before we can give its auxiliary a domain.
    tighten_domains_from_constraints(&mut model);
    crate::domain_tightening::finite::prepare_domains(&mut model)?;
    let mut model = introduce_objective_auxiliary(model)?;
    if rule_sets.iter().any(|rules| rules.name == "SAT")
        && let Some(objective) = &model.objective
        && !model
            .sat_decisions()
            .iter()
            .any(|decision| matches!(decision, crate::ast::SatEncodingDecision::Objective { .. }))
        && !model
            .root()
            .any_expression(|expression| matches!(expression, Expr::SatObjective(..)))
    {
        model.add_constraint(Expr::SatObjective(
            crate::ast::Metadata::new(),
            matches!(
                objective.direction,
                crate::ast::OptimiseDirection::Minimising
            ),
            crate::ast::Moo::new(objective.expression.clone()),
        ));
    }
    if let Some(relation) = &mut model.dominance {
        *relation = crate::objective::resolve_dominance_calls(relation);
    }
    if minion {
        lower_branching(&mut model)?;
        crate::objective::lower_dominance_components(&mut model);
    }
    let mut rewriter_stats = RewriterStats::new();
    rewriter_stats.is_optimisation_enabled = Some(!config.is_baseline());
    let mut dirty_trace = DirtyTrace::from_env();
    let run_start = Instant::now();

    if rule_trace_enabled() && default_rule_trace_enabled() {
        trace!(
            target: "rule_engine_rule_trace",
            "Model before rewriting:\n\n{}\n--\n",
            model
        );
    }
    if rule_trace_enabled() && rule_attempt_trace_enabled() {
        trace!(
            target: "rule_engine_rule_attempt_trace",
            "elapsed_s,rule_level,rule_name,rule_set,status,expression"
        );
    }

    let general_attempt_trace_enabled = tracing::enabled!(
        target: "conjure::rule_attempt",
        tracing::Level::TRACE
    );
    let csv_attempt_trace_enabled = rule_trace_enabled() && rule_attempt_trace_enabled();

    if general_attempt_trace_enabled || csv_attempt_trace_enabled {
        let mut observer = TracingObserver {
            run_start: &run_start,
            general_enabled: general_attempt_trace_enabled,
            csv_enabled: csv_attempt_trace_enabled,
        };
        rewrite_to_fixpoint(
            &mut model,
            &rules_grouped,
            &bucketed_rules,
            &mut rewriter_stats,
            &mut dirty_trace,
            config,
            &mut observer,
        );
    } else {
        let mut observer = NoopObserver;
        rewrite_to_fixpoint(
            &mut model,
            &rules_grouped,
            &bucketed_rules,
            &mut rewriter_stats,
            &mut dirty_trace,
            config,
            &mut observer,
        );
    }

    // A generator operand can become known only after comprehension expansion.
    crate::ast::eval::check_constant_operands(model.root())?;
    let run_end = Instant::now();
    rewriter_stats.rewriter_run_time = Some(run_end - run_start);
    model
        .context
        .write()
        .unwrap()
        .stats
        .add_rewriter_run(rewriter_stats);
    dirty_trace.finish(
        model
            .context
            .read()
            .unwrap()
            .stats
            .rewriter_runs
            .last()
            .expect("rewriter stats were just added"),
    );

    super::encoding_selection::resolve_encoding_choices(model.sat_decisions_mut());

    if rule_trace_enabled() && default_rule_trace_enabled() {
        trace!(
            target: "rule_engine_rule_trace",
            "Final model:\n\n{}",
            model
        );
    }

    // Flatten top-level `and` into the root constraint list (and strip `true` / propagate
    // `false`) after rewriting. Must not run mid-loop: early flattening of large expanded
    // conjunctions explodes worklist rule attempts. Solver adaptors expect one flat constraint
    // per root entry.
    if let Some(normalised_root) = finish_root_evaluator_normalisation(model.root()) {
        model.replace_root(normalised_root);
    }

    if crate::settings::channelling() == crate::settings::Channelling::Uniform {
        for (_, decl) in model.symbols().iter_local() {
            if decl.as_find().is_some()
                && decl.reprs().is_empty()
                && let Some(dom) = decl.domain()
                && let Some(selected) = crate::representation::uniform::selected(&dom, false)
                && selected.probe_for(decl).is_err()
            {
                return Err(RewriteError::UniformRepresentation(format!(
                    "uniform representation `{}` does not support `{}` with domain `{}`",
                    selected.name(),
                    decl.name(),
                    dom,
                )));
            }
        }
    }
    Ok(model)
}

/// Apply the selected rewrite strategy until no rule makes progress.
#[allow(clippy::too_many_arguments)]
fn rewrite_to_fixpoint<'rules, O: RuleAttemptObserver>(
    model: &mut Model,
    rules_grouped: &Vec<(u16, Vec<RuleData<'rules>>)>,
    bucketed_rules: &Vec<RuleGroup<'rules>>,
    stats: &mut RewriterStats,
    dirty_trace: &mut DirtyTrace,
    config: RewriteConfig,
    attempt_observer: &mut O,
) {
    let mut pass_ctx = RewritePassContext {
        rules_grouped,
        bucketed_rules,
        stats,
        dirty_trace,
        config,
        attempt_observer,
    };
    if config.worklist {
        let _ = try_rewrite_model(model, &mut pass_ctx);
    } else {
        // The baseline normally rewrites lettings first. A letting such as
        // `letting g be f` would then choose a layout for f before a higher
        // priority annotation in a constraint could select one.
        if model.root().any_expression(has_representation_annotation) {
            let _ = try_rewrite_root(model, &mut pass_ctx, true);
        }
        let mut done_something = true;
        while done_something {
            done_something = try_rewrite_model(model, &mut pass_ctx).is_some();
        }
    }
}

/// Give value lettings the same bottom-up evaluation as constraints before the
/// baseline rule scan. The worklist does this when it builds its rewrite surfaces.
fn normalise_baseline_lettings(model: &mut Model, dirty_trace: &mut DirtyTrace) {
    let mut changes = Vec::new();
    for (name, decl) in model.symbols().iter_local() {
        let Some(value) = rewritable_letting(decl) else {
            continue;
        };
        let mut arena = ExpressionArena::from_root(value);
        let root = arena.root();
        if normalise_evaluators_subtree_bottom_up(&mut arena, root, dirty_trace) {
            changes.push((name.clone(), arena.into_synced_root_expression()));
        }
    }
    if !changes.is_empty() {
        for (name, value) in changes {
            write_value_letting_expression_to_model_without_refresh(model, &name, value);
        }
        model.symbols_mut().refresh_local_binding_hashes();
    }
}

/// Run one rewrite pass, returning `None` if no rule applied.
fn try_rewrite_model<'ctx, 'rules, O: RuleAttemptObserver>(
    submodel: &mut Model,
    ctx: &mut RewritePassContext<'ctx, 'rules, O>,
) -> Option<()> {
    ctx.dirty_trace.passes += 1;
    if !ctx.config.worklist {
        normalise_baseline_lettings(submodel, ctx.dirty_trace);
        if try_rewrite_value_letting_once(submodel, ctx.rules_grouped, ctx.attempt_observer)
            .is_some()
        {
            ctx.dirty_trace.value_letting_rewrites += 1;
            increment_counter(&mut ctx.stats.rewriter_value_letting_rewrites);
            return Some(());
        }
    }

    try_rewrite_root(submodel, ctx, false)
}

/// Whether this occurrence selects its storage explicitly.
fn has_representation_annotation(expr: &Expr) -> bool {
    matches!(expr,
        Expr::TypeAnnotation(_, _, domain) | Expr::DomainAnnotation(_, _, domain)
            if domain.representation_preference().is_some())
}

/// Rewrite the root, optionally confining the baseline scan to explicit choices.
fn try_rewrite_root<'ctx, 'rules, O: RuleAttemptObserver>(
    submodel: &mut Model,
    ctx: &mut RewritePassContext<'ctx, 'rules, O>,
    annotations_only: bool,
) -> Option<()> {
    let mut did_rewrite = false;
    let mut arena = ExpressionArena::from_root(take_model_root(submodel));
    normalise_evaluators_bottom_up(&mut arena, ctx.dirty_trace);

    if ctx.config.worklist {
        return try_rewrite_model_with_worklist(submodel, ctx, arena);
    }

    'rewrite_loop: loop {
        let mut results: Vec<ApplicableRule<'_, ExpressionNodeId>> = vec![];
        let preorder_ids = rewriter_preorder_ids(&arena);
        // Iterate over rules by priority in descending order.
        'top: for (level, rule_group) in ctx.bucketed_rules.iter().enumerate() {
            ctx.dirty_trace.priority_scans += 1;
            for &node_id in &preorder_ids {
                ctx.dirty_trace.expression_visits += 1;
                let mut attempted_rule = false;
                {
                    let expr = arena.expression(node_id);
                    if annotations_only && !has_representation_annotation(expr) {
                        continue;
                    }
                    for rd in rule_group.candidates(ctx.config, expr) {
                        attempted_rule = true;
                        ctx.dirty_trace
                            .record_rule_attempt(rule_group.priority, rd.rule.name);
                        // Count rule application attempts
                        ctx.stats.rewriter_rule_application_attempts =
                            Some(ctx.stats.rewriter_rule_application_attempts.unwrap_or(0) + 1);

                        match rd.rule.apply(expr, &submodel.symbols()) {
                            Ok(red) => {
                                ctx.attempt_observer.attempted(
                                    rule_group.priority,
                                    rd,
                                    expr,
                                    RuleAttemptStatus::Success,
                                );

                                // Count successful rule applications
                                ctx.stats.rewriter_rule_applications =
                                    Some(ctx.stats.rewriter_rule_applications.unwrap_or(0) + 1);

                                // Collect applicable rules
                                results.push((
                                    RuleResult {
                                        rule_data: rd.clone(),
                                        effect: red,
                                    },
                                    level,
                                    expr.clone(),
                                    node_id,
                                    root_variable_snapshot_for_default_trace(
                                        expr,
                                        &submodel.symbols(),
                                    ),
                                ));
                            }
                            Err(_) => {
                                ctx.attempt_observer.attempted(
                                    rule_group.priority,
                                    rd,
                                    expr,
                                    RuleAttemptStatus::Failure,
                                );
                            }
                        }
                    }
                }
                if attempted_rule {
                    ctx.dirty_trace.attempted_expressions += 1;
                }
                // This expression has the highest rule priority so far, so this is what we want to
                // rewrite.
                if !results.is_empty() {
                    break 'top;
                }
            }
        }

        if !results.is_empty() {
            let selected =
                choose_rule_result_index(results.iter().map(|(result, _, _, _, _)| result));
            results.swap(0, selected);
        }

        match results.into_iter().next() {
            None => {
                submodel.replace_root(arena.into_synced_root_expression());
                break;
            }
            Some((result, _level, expr, node_id, variable_snapshot_before)) => {
                let effect = result.effect.materialise(&submodel.symbols());
                let variable_snapshots = variable_snapshot_before.map(|before| {
                    let after = snapshot_symbols_after_effect(&submodel.symbols(), &effect);
                    (before, after)
                });
                let result = RuleResult {
                    rule_data: result.rule_data,
                    effect,
                };

                // Extract the single applicable rule and apply it
                log_rule_application(
                    &result,
                    &expr,
                    &submodel.symbols(),
                    variable_snapshots
                        .as_ref()
                        .map(|(before, after)| (before, after)),
                );

                let effect_impact = RuleEffectImpact::new(&result.effect, &submodel.symbols());
                let has_model_side_effects = effect_impact.has_model_side_effects();
                let rule_name = result.rule_data.rule.name;
                let RuleResult { effect, .. } = result;
                let crate::rule_engine::rule::RuleEffect {
                    new_expression,
                    new_top,
                    symbols,
                    new_sat_decisions,
                    declaration_updates,
                    ..
                } = effect;
                // Replace expr with new_expression
                replace_focus_and_sync_ancestors(&mut arena, node_id, new_expression);

                // Apply new symbols and top level
                ctx.dirty_trace
                    .record_rewrite(rule_name, has_model_side_effects);
                for update in declaration_updates {
                    update.apply();
                }
                submodel.symbols_mut().extend(symbols);
                if effect_impact.has_new_top {
                    arena.add_root_children(new_top);
                }
                submodel.add_sat_decisions(new_sat_decisions);
                let _ =
                    normalise_evaluators_from_node_to_root(&mut arena, node_id, ctx.dirty_trace);
                if has_model_side_effects {
                    ctx.dirty_trace.record_side_effect_kept_in_arena();
                }

                #[cfg(debug_assertions)]
                {
                    // Check well-formedness without rebuilding the live arena: a rebuild would
                    // renumber nodes and can change subsequent full-scan order vs release builds.
                    submodel.replace_root(arena.expression(arena.root()).clone());
                    let assertion_context = format!("rewriter after applying rule '{rule_name}'");
                    debug_assert_model_well_formed(submodel, &assertion_context);
                }

                did_rewrite = true;
                continue 'rewrite_loop;
            }
        }
    }

    did_rewrite.then_some(())
}

fn try_rewrite_model_with_worklist<'ctx, 'rules, O: RuleAttemptObserver>(
    submodel: &mut Model,
    ctx: &mut RewritePassContext<'ctx, 'rules, O>,
    arena: ExpressionArena,
) -> Option<()> {
    let mut did_rewrite = false;
    let root_surface = 0usize;
    let (mut surfaces, mut value_letting_surfaces) = build_worklist_surfaces(submodel, arena);
    for surface in &mut surfaces {
        if surface.active {
            normalise_evaluators_bottom_up(&mut surface.arena, ctx.dirty_trace);
        }
    }
    write_worklist_surfaces_to_model(submodel, &surfaces);
    let mut scheduler = WorklistScheduler::new(&surfaces, ctx.bucketed_rules, ctx.config);
    let mut deferred_evaluators = DeferredEvaluatorWork::default();
    let mut deferred_ancestor_rules = DeferredAncestorRuleWork::default();

    loop {
        let next = loop {
            let candidate =
                scheduler.pop_next(&surfaces, ctx.bucketed_rules, ctx.config, ctx.dirty_trace);
            if let Some((_, surface, node_id, _)) = candidate
                && deferred_ancestor_rules.contains(surface, node_id)
            {
                deferred_ancestor_rules.postpone(candidate.unwrap());
                continue;
            }
            break candidate;
        };
        let crosses_priority_boundary =
            deferred_ancestor_rules.should_flush_before(next.as_ref().map(|item| item.0));
        if crosses_priority_boundary {
            // `pop_next` removes a live item from the queue. Put it back before injecting the
            // higher-priority ancestor checks that must precede it.
            if let Some((level, surface, node_id, mode)) = next {
                scheduler.enqueue_node_at_level(
                    &surfaces[surface].arena,
                    surface,
                    node_id,
                    level,
                    mode,
                    Some(ctx.dirty_trace),
                );
            }
            deferred_ancestor_rules.flush(
                &mut scheduler,
                &mut surfaces,
                &mut deferred_evaluators,
                ctx.dirty_trace,
            );
            continue;
        }

        let Some((level, surface_index, node_id, scheduled_mode)) = next else {
            if normalise_deferred_evaluators(
                &mut deferred_evaluators,
                submodel,
                &mut surfaces,
                &mut scheduler,
                ctx.dirty_trace,
            ) {
                did_rewrite = true;
                continue;
            }
            break;
        };
        ctx.dirty_trace.priority_scans += 1;
        ctx.dirty_trace.expression_visits += 1;

        let rule_group = &ctx.bucketed_rules[level];
        if !rule_group.has_candidates_at_node(ctx.config, &surfaces[surface_index].arena, node_id) {
            ctx.dirty_trace
                .record_worklist_no_candidate_pop(scheduled_mode);
            scheduler.enqueue_after_no_rewrite(
                WorklistSchedulingContext::new(
                    &surfaces[surface_index].arena,
                    surface_index,
                    ctx.bucketed_rules,
                    ctx.config,
                ),
                node_id,
                level,
                level + 1,
                scheduled_mode,
                Some(ctx.dirty_trace),
            );
            continue;
        }

        let mut results: Vec<ApplicableRule<'_, ExpressionNodeId>> = vec![];
        let mut attempted_rule = false;
        {
            let arena = &surfaces[surface_index].arena;
            let expr = arena.expression(node_id);
            for rd in rule_group.candidates_at_node(ctx.config, arena, node_id) {
                if !scheduler.should_attempt_rule(surface_index, node_id, rd) {
                    continue;
                }
                attempted_rule = true;
                ctx.dirty_trace
                    .record_rule_attempt(rule_group.priority, rd.rule.name);
                ctx.stats.rewriter_rule_application_attempts =
                    Some(ctx.stats.rewriter_rule_application_attempts.unwrap_or(0) + 1);

                match rd.rule.apply(expr, &submodel.symbols()) {
                    Ok(red) => {
                        ctx.attempt_observer.attempted(
                            rule_group.priority,
                            rd,
                            expr,
                            RuleAttemptStatus::Success,
                        );

                        ctx.stats.rewriter_rule_applications =
                            Some(ctx.stats.rewriter_rule_applications.unwrap_or(0) + 1);

                        results.push((
                            RuleResult {
                                rule_data: rd.clone(),
                                effect: red,
                            },
                            level,
                            expr.clone(),
                            node_id,
                            root_variable_snapshot_for_default_trace(expr, &submodel.symbols()),
                        ));
                    }
                    Err(_) => {
                        scheduler.record_rule_failure(surface_index, node_id, rd);
                        ctx.attempt_observer.attempted(
                            rule_group.priority,
                            rd,
                            expr,
                            RuleAttemptStatus::Failure,
                        );
                    }
                }
            }
        }

        if attempted_rule {
            ctx.dirty_trace.attempted_expressions += 1;
            ctx.dirty_trace
                .record_worklist_rule_attempt_pop(scheduled_mode);
        }

        if results.is_empty() {
            scheduler.enqueue_after_no_rewrite(
                WorklistSchedulingContext::new(
                    &surfaces[surface_index].arena,
                    surface_index,
                    ctx.bucketed_rules,
                    ctx.config,
                ),
                node_id,
                level,
                level + 1,
                scheduled_mode,
                Some(ctx.dirty_trace),
            );
            continue;
        }

        let selected = choose_rule_result_index(results.iter().map(|(result, _, _, _, _)| result));
        let (result, _level, expr, node_id, variable_snapshot_before) =
            results.swap_remove(selected);

        let effect = result.effect.materialise(&submodel.symbols());
        let variable_snapshots = variable_snapshot_before.map(|before| {
            let after = snapshot_symbols_after_effect(&submodel.symbols(), &effect);
            (before, after)
        });
        let result = RuleResult {
            rule_data: result.rule_data,
            effect,
        };

        log_rule_application(
            &result,
            &expr,
            &submodel.symbols(),
            variable_snapshots
                .as_ref()
                .map(|(before, after)| (before, after)),
        );

        let effect_impact = RuleEffectImpact::new(&result.effect, &submodel.symbols());
        let has_model_side_effects = effect_impact.has_model_side_effects();
        let rewritten_value_letting_name =
            value_letting_surface_name(&surfaces[surface_index].kind).cloned();
        let invalidates_symbol_rules =
            effect_impact.has_symbol_changes() || rewritten_value_letting_name.is_some();
        let rule_name = result.rule_data.rule.name;
        let RuleResult { effect, .. } = result;
        let crate::rule_engine::rule::RuleEffect {
            new_expression,
            new_top,
            symbols,
            new_sat_decisions,
            declaration_updates,
            ..
        } = effect;
        {
            let arena = &mut surfaces[surface_index].arena;
            arena.replace_subtree(node_id, new_expression);
        }

        ctx.dirty_trace
            .record_rewrite(rule_name, has_model_side_effects);
        for update in declaration_updates {
            update.apply();
        }
        submodel.symbols_mut().extend(symbols);
        let new_top_node_ids = if effect_impact.has_new_top {
            surfaces[root_surface].arena.add_root_children(new_top)
        } else {
            Vec::new()
        };
        submodel.add_sat_decisions(new_sat_decisions);
        let rewrite_impact_node_id = {
            let arena = &mut surfaces[surface_index].arena;
            normalise_evaluators_subtree_bottom_up(arena, node_id, ctx.dirty_trace);
            deferred_evaluators.defer_ancestors(arena, surface_index, node_id);
            deferred_ancestor_rules.defer_ancestors(arena, surface_index, node_id, level);
            node_id
        };
        scheduler.index_subtree_references(
            &surfaces[surface_index].arena,
            surface_index,
            rewrite_impact_node_id,
        );
        for &new_top_node_id in &new_top_node_ids {
            if surfaces[root_surface].arena.is_reachable(new_top_node_id) {
                normalise_evaluators_subtree_bottom_up(
                    &mut surfaces[root_surface].arena,
                    new_top_node_id,
                    ctx.dirty_trace,
                );
                deferred_evaluators.defer_ancestors(
                    &surfaces[root_surface].arena,
                    root_surface,
                    new_top_node_id,
                );
                deferred_ancestor_rules.defer_ancestors(
                    &surfaces[root_surface].arena,
                    root_surface,
                    new_top_node_id,
                    level,
                );
                scheduler.index_subtree_references(
                    &surfaces[root_surface].arena,
                    root_surface,
                    new_top_node_id,
                );
            }
        }
        if let Some(name) = rewritten_value_letting_name.as_ref() {
            write_value_letting_surface_to_model(submodel, name, &surfaces[surface_index].arena);
            ctx.dirty_trace.value_letting_rewrites += 1;
            increment_counter(&mut ctx.stats.rewriter_value_letting_rewrites);
        }
        let mut affected_names = effect_impact.invalidated_reference_names.clone();
        if let Some(name) = rewritten_value_letting_name.as_ref()
            && !affected_names.contains(name)
        {
            affected_names.push(name.clone());
        }
        let mut symbol_surface_names = effect_impact.added_names.clone();
        symbol_surface_names.extend(effect_impact.changed_names.iter().cloned());
        if let Some(name) = rewritten_value_letting_name.as_ref() {
            symbol_surface_names.retain(|candidate| candidate != name);
        }
        let synced_surfaces = sync_value_letting_surfaces(
            submodel,
            &mut surfaces,
            &mut value_letting_surfaces,
            &symbol_surface_names,
        );

        // Choosing a representation, or any other change to the model, can change which rule
        // should win for a sibling at the same priority. Do not batch across that: bring the
        // enclosing expressions up to date and re-check their rules before moving to another
        // sibling. Rewrites that only change an expression still get batched, and those are the
        // common case when unrolling.
        if has_model_side_effects {
            deferred_ancestor_rules.flush_effect_path_before_root(
                &mut scheduler,
                &mut surfaces,
                &mut deferred_evaluators,
                surface_index,
                rewrite_impact_node_id,
                ctx.dirty_trace,
            );
        }
        {
            if has_model_side_effects {
                ctx.dirty_trace.record_side_effect_kept_in_arena();
            }
            if invalidates_symbol_rules {
                scheduler.invalidate_symbol_rule_failures();
                scheduler.enqueue_node_at_level(
                    &surfaces[root_surface].arena,
                    root_surface,
                    surfaces[root_surface].arena.root(),
                    0,
                    ScheduledMode::CheckNode,
                    Some(ctx.dirty_trace),
                );
            }
            scheduler.enqueue_subtree(
                &surfaces[surface_index].arena,
                surface_index,
                rewrite_impact_node_id,
                Some(ctx.dirty_trace),
            );
            for new_top_node_id in new_top_node_ids {
                scheduler.enqueue_subtree(
                    &surfaces[root_surface].arena,
                    root_surface,
                    new_top_node_id,
                    Some(ctx.dirty_trace),
                );
            }
            for synced_surface in synced_surfaces {
                scheduler.enqueue_surface(
                    &surfaces,
                    synced_surface,
                    ctx.bucketed_rules,
                    ctx.config,
                    Some(ctx.dirty_trace),
                );
            }
            enqueue_worklist_nodes_referencing_names(
                &mut scheduler,
                &surfaces,
                &affected_names,
                ctx.dirty_trace,
            );
        }

        did_rewrite = true;
    }

    move_worklist_surfaces_to_model(submodel, surfaces);
    #[cfg(debug_assertions)]
    debug_assert_model_well_formed(submodel, "rewriter after a settled worklist pass");
    did_rewrite.then_some(())
}

#[cfg(test)]
fn enqueue_worklist_rewrite_impact(
    scheduler: &mut WorklistScheduler,
    arena: &ExpressionArena,
    surface: usize,
    node_id: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) {
    scheduler.enqueue_node_and_ancestors(arena, surface, node_id, dirty_trace);
    scheduler.enqueue_subtree(arena, surface, node_id, Some(dirty_trace));
}

/// Rebuilds and evaluates the waiting ancestors, once the worklist has run out of rule work.
///
/// Nodes are handled deepest first, so each parent is rebuilt once from children that are already
/// up to date. Doing it here rather than after every rewrite is what stops each rewrite from
/// copying the whole matrix/`and`/root chain above it. The surfaces that changed go back on the
/// worklist, and later rewrites fill the next batch.
fn normalise_deferred_evaluators(
    work: &mut DeferredEvaluatorWork,
    submodel: &mut Model,
    surfaces: &mut [RewriteSurface],
    scheduler: &mut WorklistScheduler,
    dirty_trace: &mut DirtyTrace,
) -> bool {
    if work.is_empty() {
        return false;
    }

    let nodes = deferred_nodes_in_bottom_up_order(std::mem::take(&mut work.nodes), surfaces);

    let mut affected_surfaces = HashSet::new();
    let mut changed_value_lettings = HashSet::new();
    for (surface, node_id, _) in nodes {
        let Some(rewrite_surface) = surfaces.get_mut(surface) else {
            continue;
        };
        if !rewrite_surface.active || !rewrite_surface.arena.is_reachable(node_id) {
            continue;
        }
        affected_surfaces.insert(surface);
        rewrite_surface.arena.rebuild_payload_from_children(node_id);

        // Root-list reshaping is deliberately left to the final evaluator pass.
        if node_id != rewrite_surface.arena.root()
            && normalise_evaluator_node_to_fixpoint_without_ancestor_sync(
                &mut rewrite_surface.arena,
                node_id,
                dirty_trace,
            )
        {
            scheduler.index_subtree_references(&rewrite_surface.arena, surface, node_id);
            if let Some(name) = value_letting_surface_name(&rewrite_surface.kind) {
                changed_value_lettings.insert(name.clone());
            }
        }
    }

    let mut wrote_value_letting = false;
    let mut changed_value_lettings: Vec<_> = changed_value_lettings.into_iter().collect();
    changed_value_lettings.sort();
    for name in &changed_value_lettings {
        let Some(surface) = surfaces.iter().find(|surface| {
            surface.active && value_letting_surface_name(&surface.kind) == Some(name)
        }) else {
            continue;
        };
        wrote_value_letting |=
            write_value_letting_surface_to_model_without_refresh(submodel, name, &surface.arena);
    }
    if wrote_value_letting {
        submodel.symbols_mut().refresh_local_binding_hashes();
        scheduler.invalidate_symbol_rule_failures();
        scheduler.enqueue_node_at_level(
            &surfaces[0].arena,
            0,
            surfaces[0].arena.root(),
            0,
            ScheduledMode::CheckNode,
            Some(dirty_trace),
        );
        enqueue_worklist_nodes_referencing_names(
            scheduler,
            surfaces,
            &changed_value_lettings,
            dirty_trace,
        );
    }

    let mut affected_surfaces: Vec<_> = affected_surfaces.into_iter().collect();
    affected_surfaces.sort_unstable();
    for surface in affected_surfaces.iter().copied() {
        let arena = &surfaces[surface].arena;
        scheduler.enqueue_subtree(arena, surface, arena.root(), Some(dirty_trace));
    }

    !affected_surfaces.is_empty()
}

fn deferred_nodes_in_bottom_up_order(
    nodes: impl IntoIterator<Item = (usize, ExpressionNodeId)>,
    surfaces: &[RewriteSurface],
) -> Vec<(usize, ExpressionNodeId, Option<Vec<usize>>)> {
    // Cache each rarely needed path once. Reconstructing paths inside the comparison closure would
    // turn sorting into O(n log n) parent-chain walks.
    let mut nodes: Vec<_> = nodes
        .into_iter()
        .map(|(surface, node_id)| {
            let path = surfaces
                .get(surface)
                .filter(|rewrite_surface| rewrite_surface.active)
                .filter(|rewrite_surface| rewrite_surface.arena.is_reachable(node_id))
                .map(|rewrite_surface| rewrite_surface.arena.preorder_path(node_id));
            (surface, node_id, path)
        })
        .collect();
    nodes.sort_by(
        |(left_surface, left_node, left_path), (right_surface, right_node, right_path)| {
            right_path
                .as_ref()
                .map_or(0, Vec::len)
                .cmp(&left_path.as_ref().map_or(0, Vec::len))
                .then_with(|| left_surface.cmp(right_surface))
                .then_with(|| match (left_path, right_path) {
                    (Some(left_path), Some(right_path)) => left_path.cmp(right_path),
                    _ => left_node.cmp(right_node),
                })
        },
    );
    nodes
}

/// Applies evaluator normalisation throughout an existing arena surface.
///
/// This is the initial half of the evaluator normalisation hook. Evaluation is a privileged pure
/// simplification rather than an ordinary rule: before normal rule scheduling starts, each surface
/// is normalised bottom-up so parent evaluators can assume already-normal children. Comprehensions
/// remain atomic here for the same scoped-rewrite reason as normal scheduler traversal.
fn normalise_evaluators_bottom_up(arena: &mut ExpressionArena, dirty_trace: &mut DirtyTrace) {
    normalise_evaluators_subtree_bottom_up(arena, arena.root(), dirty_trace);
}

fn normalise_evaluators_subtree_bottom_up(
    arena: &mut ExpressionArena,
    subtree_root: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) -> bool {
    let nodes = rewriter_reachable_subtree_ids(arena, subtree_root);
    let mut changed = false;

    for node_id in nodes.into_iter().rev() {
        if !arena.is_reachable(node_id) {
            continue;
        }
        changed |=
            normalise_evaluator_node_to_fixpoint_without_ancestor_sync(arena, node_id, dirty_trace);

        // Copy the child's new value one level up. Going deepest first means each parent is up
        // to date before its own evaluator runs, without touching wider ancestors every time
        // something folds. Anything above the subtree root is the caller's job: the worklist
        // defers it, the non-worklist path updates it directly.
        if node_id != subtree_root
            && let Some(parent_id) = arena.parent(node_id)
            && arena.is_reachable(parent_id)
        {
            arena.sync_payload_for_changed_child(parent_id, node_id);
        }
    }

    changed
}

/// Applies the post-rewrite evaluator hook from `node_id` up to the root.
///
/// Ordinary rules still obey the rewriter invariant that higher priority wins and, within a
/// priority, enclosing expressions are tried before descendants. Evaluators are the explicit
/// exception: after an ordinary rule changes a subtree, local full/partial evaluation is allowed to
/// fire immediately at that node and then at each ancestor because such simplification is always
/// preferable to scheduling another ordinary rule on the unevaluated expression.
fn normalise_evaluators_from_node_to_root(
    arena: &mut ExpressionArena,
    node_id: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) -> (ExpressionNodeId, bool) {
    // Ordinary rewrites can introduce fresh nested arithmetic whose children were not previously
    // scheduled. Normalise the replacement subtree bottom-up first, then walk upward so evaluator
    // simplification remains privileged without running ordinary rules to a fixpoint.
    let subtree_changed = normalise_evaluators_subtree_bottom_up(arena, node_id, dirty_trace);
    let mut came_from = node_id;
    let mut current = arena.parent(node_id);
    let mut highest_rewritten = node_id;
    let mut changed = subtree_changed;

    while let Some(current_id) = current {
        if !arena.is_reachable(current_id) {
            break;
        }

        let rewritten = if current_id == arena.root() {
            // Only deep-normalise the root child that contains the rewrite. Full-root selective
            // deep on every upward walk re-traverses every non-flat sibling and dominates CPU on
            // large models (lee-distance profile).
            normalise_root_evaluator_for_child(arena, came_from, dirty_trace)
        } else {
            normalise_evaluator_node_to_fixpoint(arena, current_id, dirty_trace)
        };
        if rewritten {
            highest_rewritten = current_id;
            changed = true;
        }
        came_from = current_id;
        current = arena.parent(current_id);
    }

    (highest_rewritten, changed)
}

/// Deep-normalises only the root constraint that `child_id` belongs to.
///
/// `child_id` must be a direct child of the arena root. Sibling constraints are left untouched.
///
/// The replacement is written to `child_id` rather than to the root. Rebuilding the root here
/// would clone every sibling constraint and re-import the whole model into the arena, which this
/// hook cannot afford: it runs after every rewrite.
fn normalise_root_evaluator_for_child(
    arena: &mut ExpressionArena,
    child_id: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) -> bool {
    let root_id = arena.root();
    if !arena.children(root_id).contains(&child_id) {
        return normalise_evaluator_node_to_fixpoint(arena, root_id, dirty_trace);
    }

    let Some(replacement) = normalise_root_constraint_deep(arena.expression(child_id)) else {
        return false;
    };

    dirty_trace.replacement_subtree_clears += 1;
    arena.replace_subtree(child_id, replacement);
    dirty_trace.record_rewrite("evaluator_normalisation_hook", false);
    sync_ancestor_payloads(arena, child_id);
    true
}

fn normalise_evaluator_node_to_fixpoint(
    arena: &mut ExpressionArena,
    node_id: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) -> bool {
    let changed =
        normalise_evaluator_node_to_fixpoint_without_ancestor_sync(arena, node_id, dirty_trace);

    if changed {
        sync_ancestor_payloads(arena, node_id);
    }

    changed
}

fn normalise_evaluator_node_to_fixpoint_without_ancestor_sync(
    arena: &mut ExpressionArena,
    node_id: ExpressionNodeId,
    dirty_trace: &mut DirtyTrace,
) -> bool {
    let mut changed = false;

    while arena.is_reachable(node_id) {
        let expr = arena.expression(node_id);
        let Some(replacement) = normalise_evaluator_local(expr) else {
            break;
        };

        dirty_trace.replacement_subtree_clears += 1;
        arena.replace_subtree(node_id, replacement);
        dirty_trace.record_rewrite("evaluator_normalisation_hook", false);
        changed = true;
    }

    changed
}

fn build_worklist_surfaces(
    submodel: &Model,
    root_arena: ExpressionArena,
) -> (Vec<RewriteSurface>, HashMap<Name, usize>) {
    let mut surfaces = vec![RewriteSurface::root(root_arena)];
    let mut value_letting_surfaces = HashMap::new();

    let symbols = submodel.symbols();
    for (name, decl) in symbols.iter_local() {
        let letting_expr = rewritable_letting(decl);
        if let Some(expr) = letting_expr {
            let surface = surfaces.len();
            surfaces.push(RewriteSurface::value_letting(name.clone(), expr));
            value_letting_surfaces.insert(name.clone(), surface);
        }
    }

    (surfaces, value_letting_surfaces)
}

fn value_letting_surface_name(kind: &RewriteSurfaceKind) -> Option<&Name> {
    match kind {
        RewriteSurfaceKind::Root => None,
        RewriteSurfaceKind::ValueLetting { name } => Some(name),
    }
}

fn current_value_letting_expression(submodel: &Model, name: &Name) -> Option<Expr> {
    let declaration = {
        let symbols = submodel.symbols();
        symbols.lookup_local(name)
    }?;
    rewritable_letting(&declaration)
}

fn sync_value_letting_surfaces(
    submodel: &Model,
    surfaces: &mut Vec<RewriteSurface>,
    value_letting_surfaces: &mut HashMap<Name, usize>,
    names: &[Name],
) -> Vec<usize> {
    let mut synced_surfaces = Vec::new();
    let mut seen = HashSet::new();

    for name in names {
        if !seen.insert(name.clone()) {
            continue;
        }

        if let Some(expr) = current_value_letting_expression(submodel, name) {
            if let Some(old_surface) = value_letting_surfaces.get(name).copied()
                && let Some(surface) = surfaces.get_mut(old_surface)
            {
                surface.active = false;
            }
            let new_surface = surfaces.len();
            surfaces.push(RewriteSurface::value_letting(name.clone(), expr));
            value_letting_surfaces.insert(name.clone(), new_surface);
            synced_surfaces.push(new_surface);
        } else if let Some(old_surface) = value_letting_surfaces.remove(name)
            && let Some(surface) = surfaces.get_mut(old_surface)
        {
            surface.active = false;
        }
    }

    synced_surfaces
}

fn write_worklist_surfaces_to_model(submodel: &mut Model, surfaces: &[RewriteSurface]) {
    let root = surfaces[0]
        .arena
        .expression(surfaces[0].arena.root())
        .clone();
    submodel.replace_root(root);

    let mut wrote_value_letting = false;
    for surface in surfaces.iter().skip(1) {
        if !surface.active {
            continue;
        }
        let Some(name) = value_letting_surface_name(&surface.kind) else {
            continue;
        };
        let expression = surface.arena.expression(surface.arena.root()).clone();
        wrote_value_letting |=
            write_value_letting_expression_to_model_without_refresh(submodel, name, expression);
    }
    if wrote_value_letting {
        submodel.symbols_mut().refresh_local_binding_hashes();
    }
}

fn move_worklist_surfaces_to_model(submodel: &mut Model, surfaces: Vec<RewriteSurface>) {
    let mut surfaces = surfaces.into_iter();
    let root = surfaces.next().expect("worklist must have a root surface");
    submodel.replace_root(root.arena.into_synced_root_expression());

    let mut wrote_value_letting = false;
    for surface in surfaces {
        if !surface.active {
            continue;
        }
        let RewriteSurfaceKind::ValueLetting { name } = surface.kind else {
            continue;
        };
        wrote_value_letting |= write_value_letting_expression_to_model_without_refresh(
            submodel,
            &name,
            surface.arena.into_synced_root_expression(),
        );
    }
    if wrote_value_letting {
        submodel.symbols_mut().refresh_local_binding_hashes();
    }
}

fn write_value_letting_surface_to_model(
    submodel: &mut Model,
    name: &Name,
    arena: &ExpressionArena,
) -> bool {
    let written = write_value_letting_surface_to_model_without_refresh(submodel, name, arena);
    if written {
        submodel.symbols_mut().refresh_local_binding_hashes();
    }
    written
}

fn write_value_letting_surface_to_model_without_refresh(
    submodel: &mut Model,
    name: &Name,
    arena: &ExpressionArena,
) -> bool {
    write_value_letting_expression_to_model_without_refresh(
        submodel,
        name,
        arena.expression_from(arena.root()),
    )
}

fn write_value_letting_expression_to_model_without_refresh(
    submodel: &mut Model,
    name: &Name,
    expression: Expr,
) -> bool {
    let declaration = {
        let symbols = submodel.symbols();
        symbols.lookup_local(name)
    };
    let Some(mut declaration) = declaration else {
        return false;
    };
    {
        let Some(mut letting) = declaration.as_value_letting_mut() else {
            return false;
        };

        *letting = expression;
    }
    true
}

/// Retry rules at references to changed declarations, including through value lettings.
fn enqueue_worklist_nodes_referencing_names(
    scheduler: &mut WorklistScheduler,
    surfaces: &[RewriteSurface],
    names: &[Name],
    dirty_trace: &mut DirtyTrace,
) {
    // A `BTreeSet` rather than a hash set: the scheduler breaks depth ties by enqueue order, so
    // the order these are inserted in has to be the same on every run.
    let mut affected_nodes = BTreeSet::new();
    let mut pending_names: Vec<_> = names.iter().collect();
    let mut visited_names = HashSet::new();
    while let Some(name) = pending_names.pop() {
        if !visited_names.insert(name) {
            continue;
        }
        let Some(reference_nodes) = scheduler.reference_nodes_by_name.get(name) else {
            continue;
        };
        for &(surface_index, reference_node) in reference_nodes {
            let Some(surface) = surfaces.get(surface_index) else {
                continue;
            };
            if !surface.active
                || !surface.arena.is_reachable(reference_node)
                || !expression_directly_references_any(
                    surface.arena.expression(reference_node),
                    std::slice::from_ref(name),
                )
            {
                continue;
            }

            // Rules can inspect a letting through its references even if its own body is unchanged.
            if let Some(letting_name) = value_letting_surface_name(&surface.kind) {
                pending_names.push(letting_name);
            }

            let mut current = Some(reference_node);
            while let Some(node_id) = current {
                affected_nodes.insert((surface_index, node_id));
                current = surface.arena.parent(node_id);
            }
        }
    }

    for (surface_index, node_id) in affected_nodes {
        let surface = &surfaces[surface_index];
        scheduler.enqueue_node_at_level(
            &surface.arena,
            surface_index,
            node_id,
            0,
            ScheduledMode::CheckNode,
            Some(dirty_trace),
        );
    }
}

#[cfg(test)]
fn collect_worklist_nodes_referencing_names(
    arena: &ExpressionArena,
    node_id: ExpressionNodeId,
    names: &[Name],
    affected_nodes: &mut Vec<ExpressionNodeId>,
) -> bool {
    if !arena.is_reachable(node_id) {
        return false;
    }

    let mut references_changed_name =
        expression_directly_references_any(arena.expression(node_id), names);
    if !matches!(arena.expression(node_id), Expr::Comprehension(_, _)) {
        for &child_id in arena.children(node_id) {
            references_changed_name |=
                collect_worklist_nodes_referencing_names(arena, child_id, names, affected_nodes);
        }
    }

    if references_changed_name {
        affected_nodes.push(node_id);
    }
    references_changed_name
}

fn expression_directly_references_any(expr: &Expr, names: &[Name]) -> bool {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return false;
    };
    names.iter().any(|name| &*reference.name() == name)
}

fn increment_counter(counter: &mut Option<usize>) {
    *counter = Some(counter.unwrap_or(0) + 1);
}

/// Returns expression node ids in rewriter preorder, without entering comprehensions.
fn rewriter_preorder_ids(arena: &ExpressionArena) -> Vec<ExpressionNodeId> {
    rewriter_reachable_subtree_ids(arena, arena.root())
}

/// Returns reachable expression node ids under `node_id` in rewriter preorder.
///
/// The rewrite pass treats comprehensions as atomic here; comprehension expansion is responsible
/// for rewriting their bodies in the right scoped context.
fn rewriter_reachable_subtree_ids(
    arena: &ExpressionArena,
    node_id: ExpressionNodeId,
) -> Vec<ExpressionNodeId> {
    fn collect(
        arena: &ExpressionArena,
        node_id: ExpressionNodeId,
        nodes: &mut Vec<ExpressionNodeId>,
    ) {
        if !arena.is_reachable(node_id) {
            return;
        }
        nodes.push(node_id);
        if matches!(arena.expression(node_id), Expr::Comprehension(_, _)) {
            return;
        }

        for child in arena.children(node_id) {
            collect(arena, *child, nodes);
        }
    }

    let mut nodes = Vec::new();
    collect(arena, node_id, &mut nodes);
    nodes
}

/// Replaces the focused expression and updates ancestor payloads to match it.
fn replace_focus_and_sync_ancestors(
    arena: &mut ExpressionArena,
    node_id: ExpressionNodeId,
    new_focus: Expr,
) {
    arena.replace_subtree(node_id, new_focus);
    sync_ancestor_payloads(arena, node_id);
}

fn sync_ancestor_payloads(arena: &mut ExpressionArena, node_id: ExpressionNodeId) {
    let mut child_id = node_id;
    let mut ancestor = arena.parent(node_id);
    while let Some(ancestor_id) = ancestor {
        // Same-arity parent update: clone only the changed child into the parent payload.
        arena.sync_payload_for_changed_child(ancestor_id, child_id);
        child_id = ancestor_id;
        ancestor = arena.parent(ancestor_id);
    }
}

fn take_model_root(model: &mut Model) -> Expr {
    model.replace_root(Expr::Root(Metadata::new(), Vec::new()))
}

fn rule_is_universal(rule_data: &RuleData<'_>) -> bool {
    rule_data.rule.prefilters.is_none()
}

fn rule_matches_self_discriminant(rule_data: &RuleData<'_>, expr_discriminant: usize) -> bool {
    rule_data
        .rule
        .prefilters
        .is_some_and(|prefilters| {
            prefilters.iter().any(|prefilter| {
                matches!(prefilter, RulePrefilter::Variant(discriminant) if *discriminant == expr_discriminant)
            })
        })
}

fn rule_matches_specific_prefilter(
    rule_data: &RuleData<'_>,
    expr: &Expr,
    arena_node: Option<(&ExpressionArena, ExpressionNodeId)>,
) -> bool {
    if rule_is_universal(rule_data) {
        return false;
    }

    let expr_discriminant = discriminant_from_value(expr);
    rule_data.rule.prefilters.is_some_and(|prefilters| {
        prefilters.iter().any(|prefilter| match prefilter {
            RulePrefilter::Variant(discriminant) => *discriminant == expr_discriminant,
            RulePrefilter::Child { child } => {
                has_direct_child_discriminant(expr, arena_node, *child)
            }
            RulePrefilter::VariantChild { variant, child } => {
                *variant == expr_discriminant
                    && has_direct_child_discriminant(expr, arena_node, *child)
            }
            RulePrefilter::Atom(atom_kind) => expr_atom_kind(expr) == Some(*atom_kind),
            RulePrefilter::ChildAtom(atom_kind) => {
                expr_has_direct_child_atom_kind(expr, *atom_kind)
            }
        })
    })
}

fn has_direct_child_discriminant(
    expr: &Expr,
    arena_node: Option<(&ExpressionArena, ExpressionNodeId)>,
    target_discriminant: usize,
) -> bool {
    if let Some((arena, node_id)) = arena_node {
        arena.has_direct_child_discriminant(node_id, target_discriminant)
    } else {
        expr_has_direct_child_discriminant(expr, &[target_discriminant])
    }
}

fn expr_atom_kind(expr: &Expr) -> Option<AtomKind> {
    match expr {
        Expr::Atomic(_, Atom::Literal(_)) => Some(AtomKind::Literal),
        Expr::Atomic(_, Atom::Reference(_)) => Some(AtomKind::Reference),
        _ => None,
    }
}

/// Returns whether `expr` has an immediate `Atomic` child of this kind.
///
/// Direct children are walked rather than read off the arena's cached child discriminants, which
/// record `Expression` variants only and so cannot tell a reference from a literal.
fn expr_has_direct_child_atom_kind(expr: &Expr, target: AtomKind) -> bool {
    let mut found = false;
    expr.for_each_expr_child(&mut |child| {
        if !found && expr_atom_kind(child) == Some(target) {
            found = true;
        }
    });
    found
}

fn expr_has_direct_child_discriminant(expr: &Expr, target_discriminants: &[usize]) -> bool {
    if target_discriminants.is_empty() {
        return false;
    }

    let mut found = false;
    expr.for_each_expr_child(&mut |child| {
        if !found && target_discriminants.contains(&discriminant_from_value(child)) {
            found = true;
        }
    });
    found
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::comprehension::ComprehensionBuilder;
    use crate::ast::{Atom, DeclarationPtr, ExpressionArena, Literal, Moo, SymbolTablePtr};
    use crate::matrix_expr;

    use super::*;

    fn int_lit(value: i32) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Literal::Int(value)))
    }

    #[test]
    fn only_the_source_letting_requires_a_value() {
        use crate::ast::DeclarationKind;

        let mut model = Model::new(Default::default());
        let division = Expr::UnsafeDiv(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(0)));
        model
            .add_symbol(DeclarationPtr::new(
                Name::user("i"),
                DeclarationKind::TemporaryValueLetting(division.clone()),
            ))
            .unwrap();
        model
            .add_symbol(DeclarationPtr::new_value_letting(
                Name::Machine(0),
                division.clone(),
            ))
            .unwrap();
        require_defined_lettings(&mut model);
        assert!(model.constraints().is_empty());

        model
            .add_symbol(DeclarationPtr::new_value_letting(Name::user("z"), division))
            .unwrap();
        require_defined_lettings(&mut model);
        assert_eq!(model.constraints().len(), 1);
        assert_eq!(
            crate::ast::eval_constant(&model.constraints()[0]),
            Some(Literal::Bool(false))
        );
    }

    fn bool_lit(value: bool) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Literal::Bool(value)))
    }

    fn root(exprs: Vec<Expr>) -> Expr {
        Expr::Root(Metadata::new(), exprs)
    }

    fn comprehension(return_expression: Expr, guards: Vec<Expr>) -> Expr {
        let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new());
        for guard in guards {
            builder = builder.guard(guard);
        }
        Expr::Comprehension(
            Metadata::new(),
            Moo::new(builder.with_return_value(return_expression)),
        )
    }

    #[test]
    fn dirty_trace_filename_replaces_path_separators_and_module_delimiters() {
        assert_eq!(
            sanitize_dirty_trace_filename("generated_tests::savilerow/quasiGroup6"),
            "generated_tests--savilerow-quasiGroup6"
        );
    }

    #[test]
    fn dirty_trace_bare_path_is_directory_destination() {
        assert_eq!(
            dirty_trace_destination_from_env_value("trace-dir".into()),
            DirtyTraceDestination::Directory(PathBuf::from("trace-dir"))
        );
    }

    #[test]
    fn dirty_trace_txt_path_is_file_destination() {
        assert_eq!(
            dirty_trace_destination_from_env_value("trace.txt".into()),
            DirtyTraceDestination::File(PathBuf::from("trace.txt"))
        );
    }

    fn reference_expr(name: &Name) -> Expr {
        use crate::ast::{Domain, Range, Reference};

        Expr::Atomic(
            Metadata::new(),
            Atom::Reference(Reference::new(DeclarationPtr::new_find(
                name.clone(),
                Domain::int(vec![Range::Bounded(1, 3)]),
            ))),
        )
    }

    fn test_rule_set_applies(_: &crate::settings::SolverFamily) -> bool {
        true
    }

    fn never_apply_test_rule(
        _: &Expr,
        _: &crate::ast::SymbolTable,
    ) -> crate::rule_engine::ApplicationResult {
        Err(crate::rule_engine::ApplicationError::RuleNotApplicable)
    }

    static TEST_RULE_SET: RuleSet<'static> =
        RuleSet::new("test-rule-set", &[], test_rule_set_applies);
    static TEST_RULE: crate::rule_engine::Rule<'static> = crate::rule_engine::Rule::new(
        "never-apply-test-rule",
        never_apply_test_rule,
        &[("test-rule-set", 1)],
    );
    static TEST_NO_TARGET_RULE: crate::rule_engine::Rule<'static> = crate::rule_engine::Rule {
        name: "no-target-test-rule",
        application: never_apply_test_rule,
        rule_sets: &[("test-rule-set", 1)],
        prefilters: Some(&[]),
        failure_invalidation: crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
    };
    static TEST_SYMBOLS_ONLY_RULE: crate::rule_engine::Rule<'static> = crate::rule_engine::Rule {
        name: "symbols-only-test-rule",
        application: never_apply_test_rule,
        rule_sets: &[("test-rule-set", 1)],
        prefilters: None,
        failure_invalidation: crate::rule_engine::RuleFailureInvalidation::SymbolsOnly,
    };
    fn test_rule_groups_at_priorities(priorities: &[u16]) -> Vec<RuleGroup<'static>> {
        priorities
            .iter()
            .map(|&priority| {
                RuleGroup::new(
                    priority,
                    vec![crate::rule_engine::RuleData {
                        rule: &TEST_RULE,
                        priority,
                        rule_set: &TEST_RULE_SET,
                    }],
                )
            })
            .collect()
    }

    fn test_rule_groups() -> Vec<RuleGroup<'static>> {
        test_rule_groups_at_priorities(&[1])
    }

    fn test_rule_groups_with_two_levels() -> Vec<RuleGroup<'static>> {
        test_rule_groups_at_priorities(&[1, 2])
    }

    fn test_rule_groups_with_no_candidate_middle_level() -> Vec<RuleGroup<'static>> {
        vec![
            RuleGroup::new(
                1,
                vec![crate::rule_engine::RuleData {
                    rule: &TEST_RULE,
                    priority: 1,
                    rule_set: &TEST_RULE_SET,
                }],
            ),
            RuleGroup::new(
                2,
                vec![crate::rule_engine::RuleData {
                    rule: &TEST_NO_TARGET_RULE,
                    priority: 2,
                    rule_set: &TEST_RULE_SET,
                }],
            ),
            RuleGroup::new(
                3,
                vec![crate::rule_engine::RuleData {
                    rule: &TEST_RULE,
                    priority: 3,
                    rule_set: &TEST_RULE_SET,
                }],
            ),
        ]
    }

    fn test_rule_groups_targeting_expr(expr: &Expr) -> Vec<RuleGroup<'static>> {
        let discriminant = discriminant_from_value(expr);
        let mut rules_by_discriminant = Vec::new();
        rules_by_discriminant.resize_with(discriminant + 1, || None);
        rules_by_discriminant[discriminant] = Some(vec![crate::rule_engine::RuleData {
            rule: &TEST_RULE,
            priority: 1,
            rule_set: &TEST_RULE_SET,
        }]);

        vec![RuleGroup {
            priority: 1,
            rules: vec![crate::rule_engine::RuleData {
                rule: &TEST_RULE,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
            rules_by_discriminant,
            universal_rules: Vec::new(),
            has_non_discriminant_filters: false,
        }]
    }

    #[test]
    fn rule_group_child_filter_matches_immediate_child_kind() {
        let bubble_discriminant = discriminant_from_value(&Expr::Bubble(
            Metadata::new(),
            Moo::new(int_lit(0)),
            Moo::new(bool_lit(true)),
        ));
        let child_prefilters: &'static [RulePrefilter] = Box::leak(
            vec![RulePrefilter::Child {
                child: bubble_discriminant,
            }]
            .into_boxed_slice(),
        );
        let child_bubble_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "child-bubble-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: Some(child_prefilters),
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let rule_group = RuleGroup::new(
            1,
            vec![crate::rule_engine::RuleData {
                rule: child_bubble_rule,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
        );
        let config = RewriteConfig::optimised();

        let expr_with_bubble_child = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::Bubble(
                Metadata::new(),
                Moo::new(int_lit(1)),
                Moo::new(bool_lit(true)),
            )),
            Moo::new(int_lit(2)),
        );
        let expr_without_bubble_child =
            Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2)));

        assert!(rule_group.has_candidates(config, &expr_with_bubble_child));
        assert_eq!(
            rule_group
                .candidates(config, &expr_with_bubble_child)
                .map(|rule_data| rule_data.rule.name)
                .collect_vec(),
            vec!["child-bubble-test-rule"]
        );
        assert!(!rule_group.has_candidates(config, &expr_without_bubble_child));
    }

    #[test]
    fn rule_group_atom_filter_matches_atomic_reference() {
        let atom_reference_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "atom-reference-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: Some(&[RulePrefilter::Atom(AtomKind::Reference)]),
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let rule_group = RuleGroup::new(
            1,
            vec![crate::rule_engine::RuleData {
                rule: atom_reference_rule,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
        );
        let config = RewriteConfig::optimised();
        let reference = reference_expr(&Name::user("x"));
        let literal = int_lit(1);
        let composite = Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2)));

        assert!(rule_group.has_candidates(config, &reference));
        assert_eq!(
            rule_group
                .candidates(config, &reference)
                .map(|rule_data| rule_data.rule.name)
                .collect_vec(),
            vec!["atom-reference-test-rule"]
        );
        assert!(!rule_group.has_candidates(config, &literal));
        assert!(!rule_group.has_candidates(config, &composite));
    }

    #[test]
    fn rule_group_child_atom_filter_matches_direct_atomic_reference_child() {
        let child_atom_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "child-atom-reference-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: Some(&[RulePrefilter::ChildAtom(AtomKind::Reference)]),
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let rule_group = RuleGroup::new(
            1,
            vec![crate::rule_engine::RuleData {
                rule: child_atom_rule,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
        );
        let config = RewriteConfig::optimised();
        let with_reference_child = Expr::Eq(
            Metadata::new(),
            Moo::new(reference_expr(&Name::user("x"))),
            Moo::new(int_lit(2)),
        );
        // Literal children have the same `Atomic` variant, so only the atom kind separates them.
        let with_literal_children =
            Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2)));
        // The reference itself is not a match: the filter is about children.
        let bare_reference = reference_expr(&Name::user("x"));

        assert!(rule_group.has_candidates(config, &with_reference_child));
        assert_eq!(
            rule_group
                .candidates(config, &with_reference_child)
                .map(|rule_data| rule_data.rule.name)
                .collect_vec(),
            vec!["child-atom-reference-test-rule"]
        );
        assert!(!rule_group.has_candidates(config, &with_literal_children));
        assert!(!rule_group.has_candidates(config, &bare_reference));
    }

    #[test]
    fn rule_group_includes_universal_rules_in_variant_buckets() {
        let lex_discriminant = discriminant_from_value(&Expr::LexLt(
            Metadata::new(),
            Moo::new(int_lit(1)),
            Moo::new(int_lit(2)),
        ));
        let lex_prefilters: &'static [RulePrefilter] =
            Box::leak(Box::new([RulePrefilter::Variant(lex_discriminant)]));
        let variant_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "variant-specific-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: Some(lex_prefilters),
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let universal_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "universal-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: None,
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let rule_group = RuleGroup::new(
            1,
            vec![
                crate::rule_engine::RuleData {
                    rule: variant_rule,
                    priority: 1,
                    rule_set: &TEST_RULE_SET,
                },
                crate::rule_engine::RuleData {
                    rule: universal_rule,
                    priority: 1,
                    rule_set: &TEST_RULE_SET,
                },
            ],
        );
        let config = RewriteConfig::optimised();
        let lex = Expr::LexLt(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2)));

        assert!(rule_group.has_candidates(config, &lex));
        assert_eq!(
            rule_group
                .candidates(config, &lex)
                .map(|rule_data| rule_data.rule.name)
                .collect_vec(),
            vec!["variant-specific-test-rule", "universal-test-rule"]
        );
    }

    #[test]
    fn rule_group_variant_child_filter_does_not_cross_product_alternatives() {
        let and_discriminant = discriminant_from_value(&Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![bool_lit(true)]),
        ));
        let or_discriminant = discriminant_from_value(&Expr::Or(
            Metadata::new(),
            Moo::new(matrix_expr![bool_lit(true)]),
        ));
        let comprehension_discriminant =
            discriminant_from_value(&comprehension(bool_lit(true), vec![]));
        let atomic_discriminant = discriminant_from_value(&bool_lit(true));
        let paired_prefilters: &'static [RulePrefilter] = Box::leak(
            vec![
                RulePrefilter::VariantChild {
                    variant: and_discriminant,
                    child: comprehension_discriminant,
                },
                RulePrefilter::VariantChild {
                    variant: or_discriminant,
                    child: atomic_discriminant,
                },
            ]
            .into_boxed_slice(),
        );
        let paired_rule: &'static crate::rule_engine::Rule<'static> =
            Box::leak(Box::new(crate::rule_engine::Rule {
                name: "paired-prefilter-test-rule",
                application: never_apply_test_rule,
                rule_sets: &[("test-rule-set", 1)],
                prefilters: Some(paired_prefilters),
                failure_invalidation:
                    crate::rule_engine::RuleFailureInvalidation::ExpressionOrSymbols,
            }));
        let rule_group = RuleGroup::new(
            1,
            vec![crate::rule_engine::RuleData {
                rule: paired_rule,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
        );
        let config = RewriteConfig::optimised();
        let and_with_comprehension = Expr::And(
            Metadata::new(),
            Moo::new(comprehension(bool_lit(true), vec![])),
        );
        let or_with_atomic = Expr::Or(Metadata::new(), Moo::new(bool_lit(true)));
        let and_with_atomic = Expr::And(Metadata::new(), Moo::new(bool_lit(true)));
        let or_with_comprehension = Expr::Or(
            Metadata::new(),
            Moo::new(comprehension(bool_lit(true), vec![])),
        );

        assert!(rule_group.has_candidates(config, &and_with_comprehension));
        assert!(rule_group.has_candidates(config, &or_with_atomic));
        assert!(!rule_group.has_candidates(config, &and_with_atomic));
        assert!(!rule_group.has_candidates(config, &or_with_comprehension));
    }

    #[test]
    fn rewriter_subtree_preorder_does_not_enter_comprehensions() {
        let tree = root(vec![
            comprehension(int_lit(1), vec![int_lit(2)]),
            int_lit(3),
        ]);
        let arena = ExpressionArena::from_root(tree);
        let root_ids = rewriter_preorder_ids(&arena);
        let comp_id = arena.children(arena.root())[0];

        assert_eq!(root_ids.len(), 3);
        assert_eq!(
            rewriter_reachable_subtree_ids(&arena, comp_id),
            vec![comp_id]
        );
    }

    #[test]
    fn worklist_ancestor_enqueue_checks_enclosing_nodes_first() {
        let tree = root(vec![Expr::Eq(
            Metadata::new(),
            Moo::new(int_lit(1)),
            Moo::new(int_lit(2)),
        )]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let arena = &surfaces[0].arena;
        let ids = rewriter_preorder_ids(arena);
        let root_id = ids[0];
        let eq_id = ids[1];
        let left_leaf_id = ids[2];

        let rule_groups = test_rule_groups();
        let mut scheduler = WorklistScheduler::empty(&rule_groups);
        let mut dirty_trace = DirtyTrace::default();

        scheduler.enqueue_node_and_ancestors(arena, 0, left_leaf_id, &mut dirty_trace);

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, root_id, ScheduledMode::CheckNode))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, eq_id, ScheduledMode::CheckNode))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, left_leaf_id, ScheduledMode::CheckNode))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            None
        );
    }

    #[test]
    fn worklist_level_order_prefers_ancestors_over_earlier_descendants() {
        let tree = root(vec![Expr::Eq(
            Metadata::new(),
            Moo::new(int_lit(1)),
            Moo::new(int_lit(2)),
        )]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let arena = &surfaces[0].arena;
        let ids = rewriter_preorder_ids(arena);
        let eq_id = ids[1];
        let left_leaf_id = ids[2];

        let rule_groups = test_rule_groups();
        let mut scheduler = WorklistScheduler::empty(&rule_groups);
        let mut dirty_trace = DirtyTrace::default();

        scheduler.enqueue_node_at_level(
            arena,
            0,
            left_leaf_id,
            0,
            ScheduledMode::CheckNode,
            Some(&mut dirty_trace),
        );
        scheduler.enqueue_node_at_level(
            arena,
            0,
            eq_id,
            0,
            ScheduledMode::CheckNode,
            Some(&mut dirty_trace),
        );

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, eq_id, ScheduledMode::CheckNode))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, left_leaf_id, ScheduledMode::CheckNode))
        );
    }

    #[test]
    fn worklist_subtree_descends_lazily_in_breadth_first_order() {
        let tree = root(vec![
            Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2))),
            int_lit(3),
        ]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let arena = &surfaces[0].arena;
        let ids = rewriter_preorder_ids(arena);
        let root_id = ids[0];
        let eq_id = ids[1];
        let left_leaf_id = ids[2];
        let right_leaf_id = ids[3];
        let root_sibling_id = ids[4];

        let rule_groups = test_rule_groups_with_two_levels();
        let mut scheduler =
            WorklistScheduler::new(&surfaces, &rule_groups, RewriteConfig::optimised());
        let mut dirty_trace = DirtyTrace::default();

        let root_work = scheduler.pop_next(
            &surfaces,
            &rule_groups,
            RewriteConfig::optimised(),
            &mut dirty_trace,
        );
        assert_eq!(
            root_work,
            Some((0, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            None
        );

        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(arena, 0, &rule_groups, RewriteConfig::optimised()),
            root_id,
            0,
            1,
            ScheduledMode::TraverseSubtreeRoot,
            Some(&mut dirty_trace),
        );
        let eq_work = scheduler.pop_next(
            &surfaces,
            &rule_groups,
            RewriteConfig::optimised(),
            &mut dirty_trace,
        );
        assert_eq!(
            eq_work,
            Some((0, 0, eq_id, ScheduledMode::TraverseSubtreeDescendant))
        );
        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(arena, 0, &rule_groups, RewriteConfig::optimised()),
            eq_id,
            0,
            1,
            ScheduledMode::TraverseSubtreeDescendant,
            Some(&mut dirty_trace),
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((
                0,
                0,
                root_sibling_id,
                ScheduledMode::TraverseSubtreeDescendant
            ))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, left_leaf_id, ScheduledMode::TraverseSubtreeDescendant))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((
                0,
                0,
                right_leaf_id,
                ScheduledMode::TraverseSubtreeDescendant
            ))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((1, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            None
        );

        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(arena, 0, &rule_groups, RewriteConfig::optimised()),
            root_id,
            1,
            2,
            ScheduledMode::TraverseSubtreeRoot,
            Some(&mut dirty_trace),
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((1, 0, eq_id, ScheduledMode::TraverseSubtreeDescendant))
        );
    }

    #[test]
    fn worklist_refreshes_stale_subtree_carrier_after_descendant_rewrite() {
        let tree = root(vec![
            Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2))),
            int_lit(3),
        ]);
        let mut surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let ids = rewriter_preorder_ids(&surfaces[0].arena);
        let root_id = ids[0];
        let eq_id = ids[1];
        let root_sibling_id = ids[4];

        let rule_groups = test_rule_groups_with_two_levels();
        let mut scheduler =
            WorklistScheduler::new(&surfaces, &rule_groups, RewriteConfig::optimised());
        let mut dirty_trace = DirtyTrace::default();

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );
        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(
                &surfaces[0].arena,
                0,
                &rule_groups,
                RewriteConfig::optimised(),
            ),
            root_id,
            0,
            1,
            ScheduledMode::TraverseSubtreeRoot,
            Some(&mut dirty_trace),
        );

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, eq_id, ScheduledMode::TraverseSubtreeDescendant))
        );
        replace_focus_and_sync_ancestors(&mut surfaces[0].arena, eq_id, int_lit(10));
        enqueue_worklist_rewrite_impact(
            &mut scheduler,
            &surfaces[0].arena,
            0,
            eq_id,
            &mut dirty_trace,
        );

        let mut found_refreshed_root = false;
        for _ in 0..32 {
            let Some((level, surface, node_id, mode)) = scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace,
            ) else {
                break;
            };
            if (level, surface, node_id, mode)
                == (1, 0, root_id, ScheduledMode::TraverseSubtreeRoot)
            {
                found_refreshed_root = true;
                scheduler.enqueue_after_no_rewrite(
                    WorklistSchedulingContext::new(
                        &surfaces[0].arena,
                        0,
                        &rule_groups,
                        RewriteConfig::optimised(),
                    ),
                    root_id,
                    1,
                    2,
                    ScheduledMode::TraverseSubtreeRoot,
                    Some(&mut dirty_trace),
                );
                break;
            }
            scheduler.enqueue_after_no_rewrite(
                WorklistSchedulingContext::new(
                    &surfaces[surface].arena,
                    surface,
                    &rule_groups,
                    RewriteConfig::optimised(),
                ),
                node_id,
                level,
                level + 1,
                mode,
                Some(&mut dirty_trace),
            );
        }
        assert!(found_refreshed_root);

        let mut found_sibling_at_next_level = false;
        for _ in 0..32 {
            let Some((level, _surface, node_id, mode)) = scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace,
            ) else {
                break;
            };
            if (level, node_id, mode)
                == (1, root_sibling_id, ScheduledMode::TraverseSubtreeDescendant)
            {
                found_sibling_at_next_level = true;
                break;
            }
        }
        assert!(found_sibling_at_next_level);
    }

    #[test]
    fn worklist_prunes_child_subtrees_without_candidates_at_level() {
        let eq = Expr::Eq(Metadata::new(), Moo::new(int_lit(1)), Moo::new(int_lit(2)));
        let tree = root(vec![eq.clone(), int_lit(3)]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let arena = &surfaces[0].arena;
        let ids = rewriter_preorder_ids(arena);
        let root_id = ids[0];
        let eq_id = ids[1];

        let rule_groups = test_rule_groups_targeting_expr(&eq);
        let mut scheduler =
            WorklistScheduler::new(&surfaces, &rule_groups, RewriteConfig::optimised());
        let mut dirty_trace = DirtyTrace::default();

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );
        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(arena, 0, &rule_groups, RewriteConfig::optimised()),
            root_id,
            0,
            1,
            ScheduledMode::TraverseSubtreeRoot,
            Some(&mut dirty_trace),
        );

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, eq_id, ScheduledMode::TraverseSubtreeDescendant))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            None
        );
    }

    #[test]
    fn worklist_no_rewrite_skips_levels_without_candidates_for_subtree() {
        let tree = root(vec![int_lit(1)]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let arena = &surfaces[0].arena;
        let ids = rewriter_preorder_ids(arena);
        let root_id = ids[0];
        let child_id = ids[1];

        let rule_groups = test_rule_groups_with_no_candidate_middle_level();
        let mut scheduler =
            WorklistScheduler::new(&surfaces, &rule_groups, RewriteConfig::optimised());
        let mut dirty_trace = DirtyTrace::default();

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );

        scheduler.enqueue_after_no_rewrite(
            WorklistSchedulingContext::new(arena, 0, &rule_groups, RewriteConfig::optimised()),
            root_id,
            0,
            1,
            ScheduledMode::TraverseSubtreeRoot,
            Some(&mut dirty_trace),
        );

        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((0, 0, child_id, ScheduledMode::TraverseSubtreeDescendant))
        );
        assert_eq!(
            scheduler.pop_next(
                &surfaces,
                &rule_groups,
                RewriteConfig::optimised(),
                &mut dirty_trace
            ),
            Some((2, 0, root_id, ScheduledMode::TraverseSubtreeRoot))
        );
    }

    #[test]
    fn worklist_reference_invalidation_schedules_affected_path_once() {
        let x = Name::user("x");
        let tree = root(vec![
            Expr::Eq(
                Metadata::new(),
                Moo::new(reference_expr(&x)),
                Moo::new(int_lit(1)),
            ),
            int_lit(2),
        ]);
        let arena = ExpressionArena::from_root(tree);
        let ids = rewriter_preorder_ids(&arena);
        let root_id = ids[0];
        let eq_id = ids[1];
        let reference_id = ids[2];

        let mut affected_nodes = Vec::new();
        collect_worklist_nodes_referencing_names(
            &arena,
            arena.root(),
            std::slice::from_ref(&x),
            &mut affected_nodes,
        );

        assert_eq!(
            affected_nodes.into_iter().rev().collect_vec(),
            vec![root_id, eq_id, reference_id]
        );
    }

    #[test]
    fn worklist_caches_symbols_only_failures_until_symbols_change() {
        let tree = root(vec![int_lit(1)]);
        let surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(tree))];
        let node_id = surfaces[0].arena.root();
        let rule_groups = vec![RuleGroup::new(
            1,
            vec![crate::rule_engine::RuleData {
                rule: &TEST_SYMBOLS_ONLY_RULE,
                priority: 1,
                rule_set: &TEST_RULE_SET,
            }],
        )];
        let rule_data = &rule_groups[0].rules[0];
        let mut scheduler = WorklistScheduler::empty(&rule_groups);

        assert!(scheduler.should_attempt_rule(0, node_id, rule_data));
        scheduler.record_rule_failure(0, node_id, rule_data);
        assert!(!scheduler.should_attempt_rule(0, node_id, rule_data));

        scheduler.invalidate_symbol_rule_failures();
        assert!(scheduler.should_attempt_rule(0, node_id, rule_data));
    }

    #[test]
    fn evaluator_batches_ancestor_work_until_the_worklist_is_empty() {
        let x = Name::user("x");
        let and = Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![bool_lit(true), reference_expr(&x)]),
        );
        let mut surfaces = vec![RewriteSurface::root(ExpressionArena::from_root(root(
            vec![and],
        )))];
        let ids = rewriter_preorder_ids(&surfaces[0].arena);
        let and_id = ids
            .iter()
            .copied()
            .find(|&node_id| matches!(surfaces[0].arena.expression(node_id), Expr::And(..)))
            .expect("and node");
        let true_id = ids
            .iter()
            .copied()
            .find(|&node_id| surfaces[0].arena.expression(node_id) == &bool_lit(true))
            .expect("true literal");

        replace_focus_and_sync_ancestors(&mut surfaces[0].arena, true_id, bool_lit(false));
        let mut work = DeferredEvaluatorWork::default();
        work.defer_ancestors(&mut surfaces[0].arena, 0, true_id);
        work.defer_ancestors(&mut surfaces[0].arena, 0, true_id);
        assert_eq!(
            work.nodes.len(),
            3,
            "matrix, `and`, and root ancestors are unique"
        );
        assert!(matches!(
            surfaces[0].arena.expression(and_id),
            Expr::And(..)
        ));

        let rule_groups = Vec::new();
        let mut scheduler = WorklistScheduler::empty(&rule_groups);
        let mut dirty_trace = DirtyTrace::default();
        assert!(normalise_deferred_evaluators(
            &mut work,
            &mut Model::new(Default::default()),
            &mut surfaces,
            &mut scheduler,
            &mut dirty_trace,
        ));
        assert_eq!(surfaces[0].arena.expression(and_id), &bool_lit(false));
        assert!(work.is_empty());
    }
}
