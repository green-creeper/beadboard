//! Cross-project dependency graph index, readiness calculation, filtering, sorting, and tree flattening.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, Utc};

use crate::beads::client::normalize_dep_id;
use crate::beads::types::{Bead, BeadKey, RawDep, StatusCategory, StatusDef};
use crate::config::AppConfig;

/// Scope of projects included in a query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProjectScope {
    #[default]
    AllProjects,
    SingleProject(String),
}

/// Status filter mode for issue queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StatusFilter {
    #[default]
    All,
    OpenOnly,
    Specific(Vec<String>),
}

/// Author/origin filter matching human vs agent actors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OriginFilter {
    #[default]
    All,
    Human,
    Agent,
}

/// Field scope for in-memory text search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchScope {
    #[default]
    All,
    Title,
    Description,
    Notes,
    Id,
}

/// Sort order for flat queries and sibling groups within the tree view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Priority,
    /// Descending updated timestamp with epic child-update bubble-up.
    Updated,
    Created,
    /// In Progress / Needs You first, then Open/Ready, Blocked, Deferred, Closed.
    Status,
}

/// Pure in-memory filter specification shared across Tree, Board, Focus, Graph, and Epics views.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryFilter {
    pub project_scope: ProjectScope,
    pub status: StatusFilter,
    pub hide_closed: bool,
    pub show_archived: bool,
    pub priorities: Vec<u8>,
    pub issue_types: Vec<String>,
    pub labels: Vec<String>,
    pub origin: OriginFilter,
    pub epic_subtree_root: Option<BeadKey>,
    pub search_query: String,
    pub search_scope: SearchScope,
}

impl QueryFilter {
    /// Returns `true` if any filter narrowing criterion (beyond project scope) is active.
    pub fn is_active(&self) -> bool {
        self.status != StatusFilter::All
            || self.hide_closed
            || self.show_archived
            || !self.priorities.is_empty()
            || !self.issue_types.is_empty()
            || !self.labels.is_empty()
            || self.origin != OriginFilter::All
            || self.epic_subtree_root.is_some()
            || !self.search_query.trim().is_empty()
    }

    /// Clear all narrowing filters while preserving `project_scope`.
    pub fn reset(&mut self) {
        self.status = StatusFilter::All;
        self.hide_closed = false;
        self.show_archived = false;
        self.priorities.clear();
        self.issue_types.clear();
        self.labels.clear();
        self.origin = OriginFilter::All;
        self.epic_subtree_root = None;
        self.search_query.clear();
        self.search_scope = SearchScope::All;
    }
}

/// Derived readiness, hierarchy, and blast-radius metadata for a single bead.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComputedBeadState {
    pub is_closed: bool,
    pub is_blocked: bool,
    pub is_ready: bool,
    pub needs_you: bool,
    pub unmet_blockers: Vec<BeadKey>,
    /// Count of unique non-closed beads waiting on this bead (direct and transitive).
    pub downstream_waiting_count: usize,
    /// `(closed_children, total_children)` for epics or any bead with children.
    pub epic_progress: Option<(usize, usize)>,
    pub blocked_children_count: usize,
    /// Parsed `updated_at` timestamp (falling back to `created_at` when `updated_at` is absent).
    pub effective_updated_at: Option<DateTime<Utc>>,
}

/// Flattened visible row for GPUI `UniformList` rendering of the hierarchical tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatTreeRow {
    pub key: BeadKey,
    pub depth: usize,
    pub has_children: bool,
    pub is_expanded: bool,
    pub is_last_sibling: bool,
    /// One entry per ancestor level (`len() == depth`).
    /// `ancestor_continuations[d]` is `true` when the ancestor at level `d` has a following sibling.
    pub ancestor_continuations: Vec<bool>,
}

/// Cross-project dependency graph, computed readiness index, and query engine.
#[derive(Clone, Debug, Default)]
pub struct GraphIndex {
    beads: HashMap<BeadKey, Bead>,
    statuses_by_project: HashMap<String, Vec<StatusDef>>,
    /// Maps bare bead IDs to all loaded `BeadKey`s sharing that ID.
    ids_to_keys: HashMap<String, Vec<BeadKey>>,
    pub parent_to_children: HashMap<BeadKey, Vec<BeadKey>>,
    pub child_to_parent: HashMap<BeadKey, BeadKey>,
    pub blocked_by: HashMap<BeadKey, Vec<BeadKey>>,
    pub blocks_downstream: HashMap<BeadKey, Vec<BeadKey>>,
    pub related: HashMap<BeadKey, Vec<(BeadKey, String)>>,
    pub computed: HashMap<BeadKey, ComputedBeadState>,
}

impl GraphIndex {
    /// Build a new `GraphIndex` from normalized beads keyed by `BeadKey` and per-project statuses.
    pub fn build(
        beads: HashMap<BeadKey, Bead>,
        statuses_by_project: HashMap<String, Vec<StatusDef>>,
    ) -> Self {
        let mut ids_to_keys: HashMap<String, Vec<BeadKey>> = HashMap::new();
        for key in beads.keys() {
            ids_to_keys
                .entry(key.id.clone())
                .or_default()
                .push(key.clone());
        }
        for keys in ids_to_keys.values_mut() {
            keys.sort();
        }

        let mut index = Self {
            beads,
            statuses_by_project,
            ids_to_keys,
            parent_to_children: HashMap::new(),
            child_to_parent: HashMap::new(),
            blocked_by: HashMap::new(),
            blocks_downstream: HashMap::new(),
            related: HashMap::new(),
            computed: HashMap::new(),
        };

        index.populate_edges();
        index.recompute_states();
        index
    }

    /// Return the normalized bead for `key`, if present.
    pub fn get_bead(&self, key: &BeadKey) -> Option<&Bead> {
        self.beads.get(key)
    }

    /// Return the computed metadata for `key`, if present.
    pub fn get_computed(&self, key: &BeadKey) -> Option<&ComputedBeadState> {
        self.computed.get(key)
    }

    /// Iterate over all loaded `(BeadKey, Bead)` entries.
    pub fn iter(&self) -> impl Iterator<Item = (&BeadKey, &Bead)> {
        self.beads.iter()
    }

    /// Number of indexed beads across all projects.
    pub fn len(&self) -> usize {
        self.beads.len()
    }

    /// Returns `true` when no beads are indexed.
    pub fn is_empty(&self) -> bool {
        self.beads.is_empty()
    }

    /// Resolve a dependency target ID relative to `source_project`.
    ///
    /// Resolution order:
    /// 1. Same-project bead matching the normalized ID.
    /// 2. Explicit `project_id:bead_id` cross-project reference.
    /// 3. First sorted loaded bead across other projects sharing that bare ID.
    pub fn resolve_target_key(&self, source_project: &str, raw_target: &str) -> Option<BeadKey> {
        let target = normalize_dep_id(raw_target);
        if target.is_empty() {
            return None;
        }

        let same_project = BeadKey::new(source_project, &target);
        if self.beads.contains_key(&same_project) {
            return Some(same_project);
        }

        if let Some((proj, id)) = target.split_once(':') {
            let explicit = BeadKey::new(proj.trim(), id.trim());
            if self.beads.contains_key(&explicit) {
                return Some(explicit);
            }
        }

        self.ids_to_keys
            .get(&target)
            .and_then(|matches| matches.first().cloned())
    }

    /// Resolve the semantic `StatusCategory` for a status string in a project.
    pub fn status_category(&self, project_id: &str, status: &str) -> StatusCategory {
        let normalized = status.trim();
        if let Some(defs) = self.statuses_by_project.get(project_id)
            && let Some(def) = defs
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(normalized))
        {
            return def.category;
        }
        StatusCategory::default_for_name(normalized)
    }

    /// Returns `true` when `status` resolves to the `Done` category for `project_id`.
    pub fn is_closed_status(&self, project_id: &str, status: &str) -> bool {
        self.status_category(project_id, status) == StatusCategory::Done
    }

    /// Return `root` and all transitive descendant keys reachable via `parent_to_children`.
    pub fn subtree_keys(&self, root: &BeadKey) -> HashSet<BeadKey> {
        let mut out = HashSet::new();
        let mut stack = vec![root.clone()];
        while let Some(current) = stack.pop() {
            if !out.insert(current.clone()) {
                continue;
            }
            if let Some(children) = self.parent_to_children.get(&current) {
                for child in children {
                    if !out.contains(child) {
                        stack.push(child.clone());
                    }
                }
            }
        }
        out
    }

    /// Filter and sort all matching bead keys into a flat list.
    pub fn query_keys(
        &self,
        filter: &QueryFilter,
        sort: SortOrder,
        config: &AppConfig,
    ) -> Vec<BeadKey> {
        let visible_set = self.visible_key_set(filter, config);
        let mut keys: Vec<BeadKey> = visible_set.iter().cloned().collect();
        let sort_ts_cache = self.build_visible_sort_timestamps(&visible_set, sort);
        keys.sort_by(|a, b| self.compare_keys(a, b, sort, &sort_ts_cache));
        keys
    }

    /// Build flattened visible rows suitable for GPUI `UniformList` rendering.
    pub fn build_tree_rows(
        &self,
        filter: &QueryFilter,
        sort: SortOrder,
        expanded: &HashSet<BeadKey>,
        config: &AppConfig,
    ) -> Vec<FlatTreeRow> {
        let mut visible = self.visible_key_set(filter, config);

        // When drilled into an epic subtree, keep the existing root anchored so
        // open descendants remain reachable even if the root itself is filtered (e.g. closed).
        if let Some(ref root) = filter.epic_subtree_root
            && self.beads.contains_key(root)
            && !visible.is_empty()
        {
            visible.insert(root.clone());
        }

        if visible.is_empty() {
            return Vec::new();
        }

        let sort_ts_cache = self.build_visible_sort_timestamps(&visible, sort);

        // Map each visible key to its visible children (sorted).
        let mut visible_children: HashMap<BeadKey, Vec<BeadKey>> = HashMap::new();
        let mut has_visible_parent: HashSet<BeadKey> = HashSet::new();

        if let Some(ref root) = filter.epic_subtree_root
            && visible.contains(root)
        {
            // In subtree drill-down mode, reparent each visible descendant to its nearest
            // visible ancestor (falling back to the drill-down root) so open grandchildren
            // under closed intermediate nodes are never dropped.
            for key in &visible {
                if key == root {
                    continue;
                }
                let mut parent = None;
                let mut cursor = key.clone();
                let mut visited = HashSet::new();
                visited.insert(cursor.clone());
                while let Some(ancestor) = self.child_to_parent.get(&cursor) {
                    if !visited.insert(ancestor.clone()) {
                        break;
                    }
                    if visible.contains(ancestor) {
                        parent = Some(ancestor.clone());
                        break;
                    }
                    cursor = ancestor.clone();
                }
                let effective_parent = parent.unwrap_or_else(|| root.clone());
                visible_children
                    .entry(effective_parent)
                    .or_default()
                    .push(key.clone());
                has_visible_parent.insert(key.clone());
            }
            for kids in visible_children.values_mut() {
                kids.sort_by(|a, b| self.compare_keys(a, b, sort, &sort_ts_cache));
            }
        } else {
            for key in &visible {
                if let Some(children) = self.parent_to_children.get(key) {
                    let mut kids: Vec<BeadKey> = children
                        .iter()
                        .filter(|child| {
                            visible.contains(*child)
                                && *child != key
                                && filter.epic_subtree_root.as_ref() != Some(*child)
                        })
                        .cloned()
                        .collect();
                    if !kids.is_empty() {
                        kids.sort_by(|a, b| self.compare_keys(a, b, sort, &sort_ts_cache));
                        for kid in &kids {
                            has_visible_parent.insert(kid.clone());
                        }
                        visible_children.insert(key.clone(), kids);
                    }
                }
            }
        }

        // Determine root rows.
        let mut roots: Vec<BeadKey> = if let Some(ref root) = filter.epic_subtree_root
            && visible.contains(root)
        {
            vec![root.clone()]
        } else {
            visible
                .iter()
                .filter(|key| !has_visible_parent.contains(*key))
                .cloned()
                .collect()
        };
        roots.sort_by(|a, b| self.compare_keys(a, b, sort, &sort_ts_cache));

        let mut rows = Vec::with_capacity(visible.len());
        let mut emitted: HashSet<BeadKey> = HashSet::new();
        let root_count = roots.len();

        for (idx, root_key) in roots.into_iter().enumerate() {
            let is_last = idx + 1 == root_count;
            self.push_tree_row(
                &root_key,
                0,
                is_last,
                &[],
                &visible_children,
                expanded,
                filter.epic_subtree_root.as_ref(),
                &mut emitted,
                &mut rows,
            );
        }

        // Safety net for any disconnected parent-child cycle whose nodes all had visible parents.
        // Do NOT emit children legitimately hidden beneath a collapsed root.
        if filter.epic_subtree_root.is_none() {
            let mut reachable = HashSet::new();
            let mut stack: Vec<BeadKey> = emitted.iter().cloned().collect();
            while let Some(node) = stack.pop() {
                if !reachable.insert(node.clone()) {
                    continue;
                }
                if let Some(children) = visible_children.get(&node) {
                    for child in children {
                        if !reachable.contains(child) {
                            stack.push(child.clone());
                        }
                    }
                }
            }

            if reachable.len() < visible.len() {
                let mut cycle_candidates: Vec<BeadKey> = visible
                    .iter()
                    .filter(|k| !reachable.contains(*k))
                    .cloned()
                    .collect();
                cycle_candidates.sort_by(|a, b| self.compare_keys(a, b, sort, &sort_ts_cache));
                for key in cycle_candidates {
                    if reachable.contains(&key) {
                        continue;
                    }
                    self.push_tree_row(
                        &key,
                        0,
                        true,
                        &[],
                        &visible_children,
                        expanded,
                        None,
                        &mut emitted,
                        &mut rows,
                    );
                    let mut inner_stack = vec![key];
                    while let Some(node) = inner_stack.pop() {
                        if !reachable.insert(node.clone()) {
                            continue;
                        }
                        if let Some(children) = visible_children.get(&node) {
                            for child in children {
                                if !reachable.contains(child) {
                                    inner_stack.push(child.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tree_row(
        &self,
        key: &BeadKey,
        depth: usize,
        is_last_sibling: bool,
        ancestor_continuations: &[bool],
        visible_children: &HashMap<BeadKey, Vec<BeadKey>>,
        expanded: &HashSet<BeadKey>,
        subtree_root: Option<&BeadKey>,
        emitted: &mut HashSet<BeadKey>,
        rows: &mut Vec<FlatTreeRow>,
    ) {
        if !emitted.insert(key.clone()) {
            return;
        }

        let children: Vec<&BeadKey> = visible_children
            .get(key)
            .map(|kids| kids.iter().filter(|k| !emitted.contains(*k)).collect())
            .unwrap_or_default();
        let has_children = !children.is_empty();
        // Keep the explicit drill-down root expanded so its children are immediately visible.
        let is_expanded = has_children && (expanded.contains(key) || subtree_root == Some(key));

        rows.push(FlatTreeRow {
            key: key.clone(),
            depth,
            has_children,
            is_expanded,
            is_last_sibling,
            ancestor_continuations: ancestor_continuations.to_vec(),
        });

        if is_expanded {
            let mut next_continuations = Vec::with_capacity(ancestor_continuations.len() + 1);
            next_continuations.extend_from_slice(ancestor_continuations);
            next_continuations.push(!is_last_sibling);

            let child_count = children.len();
            for (idx, child_key) in children.into_iter().enumerate() {
                let child_is_last = idx + 1 == child_count;
                self.push_tree_row(
                    child_key,
                    depth + 1,
                    child_is_last,
                    &next_continuations,
                    visible_children,
                    expanded,
                    subtree_root,
                    emitted,
                    rows,
                );
            }
        }
    }

    fn populate_edges(&mut self) {
        let mut keys: Vec<BeadKey> = self.beads.keys().cloned().collect();
        keys.sort();

        let mut parent_sets: HashMap<BeadKey, HashSet<BeadKey>> = HashMap::new();
        let mut child_to_parent: HashMap<BeadKey, BeadKey> = HashMap::new();
        let mut blocked_by_sets: HashMap<BeadKey, HashSet<BeadKey>> = HashMap::new();
        let mut blocks_downstream_sets: HashMap<BeadKey, HashSet<BeadKey>> = HashMap::new();
        let mut related_sets: HashMap<BeadKey, HashSet<(BeadKey, String)>> = HashMap::new();

        for key in &keys {
            let Some(bead) = self.beads.get(key) else {
                continue;
            };

            // Parent-child edge (from explicit `parent` field or `parent-child` dependency).
            if let Some(raw_parent) = bead.effective_parent()
                && let Some(parent_key) = self.resolve_target_key(&key.project_id, raw_parent)
                && parent_key != *key
            {
                parent_sets
                    .entry(parent_key.clone())
                    .or_default()
                    .insert(key.clone());
                child_to_parent.insert(key.clone(), parent_key);
            }

            // Outgoing dependencies on `bead`.
            for dep in &bead.dependencies {
                self.record_raw_dep(
                    key,
                    dep,
                    false,
                    &mut parent_sets,
                    &mut child_to_parent,
                    &mut blocked_by_sets,
                    &mut blocks_downstream_sets,
                    &mut related_sets,
                );
            }

            // Incoming dependents (defensive support for asymmetric payloads).
            for dep in &bead.dependents {
                self.record_raw_dep(
                    key,
                    dep,
                    true,
                    &mut parent_sets,
                    &mut child_to_parent,
                    &mut blocked_by_sets,
                    &mut blocks_downstream_sets,
                    &mut related_sets,
                );
            }
        }

        self.child_to_parent = child_to_parent;

        for (k, set) in parent_sets {
            let mut v: Vec<BeadKey> = set.into_iter().collect();
            v.sort();
            self.parent_to_children.insert(k, v);
        }
        for (k, set) in blocked_by_sets {
            let mut v: Vec<BeadKey> = set.into_iter().collect();
            v.sort();
            self.blocked_by.insert(k, v);
        }
        for (k, set) in blocks_downstream_sets {
            let mut v: Vec<BeadKey> = set.into_iter().collect();
            v.sort();
            self.blocks_downstream.insert(k, v);
        }
        for (k, set) in related_sets {
            let mut v: Vec<(BeadKey, String)> = set.into_iter().collect();
            v.sort();
            self.related.insert(k, v);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_raw_dep(
        &self,
        source_key: &BeadKey,
        dep: &RawDep,
        is_dependent: bool,
        parent_sets: &mut HashMap<BeadKey, HashSet<BeadKey>>,
        child_to_parent: &mut HashMap<BeadKey, BeadKey>,
        blocked_by_sets: &mut HashMap<BeadKey, HashSet<BeadKey>>,
        blocks_downstream_sets: &mut HashMap<BeadKey, HashSet<BeadKey>>,
        related_sets: &mut HashMap<BeadKey, HashSet<(BeadKey, String)>>,
    ) {
        let raw_target = if !dep.depends_on_id.is_empty() {
            dep.depends_on_id.as_str()
        } else {
            dep.issue_id.as_deref().unwrap_or_default()
        };
        let Some(target_key) = self.resolve_target_key(&source_key.project_id, raw_target) else {
            return;
        };
        if target_key == *source_key {
            return;
        }

        let dep_type = normalize_dep_type(&dep.dep_type);
        match dep_type.as_str() {
            "blocks" => {
                let (blocker, blocked) = if is_dependent {
                    (source_key.clone(), target_key)
                } else {
                    (target_key, source_key.clone())
                };
                blocked_by_sets
                    .entry(blocked.clone())
                    .or_default()
                    .insert(blocker.clone());
                blocks_downstream_sets
                    .entry(blocker)
                    .or_default()
                    .insert(blocked);
            }
            "parent-child" => {
                let (parent, child) = if is_dependent {
                    (source_key.clone(), target_key)
                } else {
                    (target_key, source_key.clone())
                };
                // Keep one canonical parent per child so trees never duplicate a bead.
                if let Some(existing_parent) = child_to_parent.get(&child)
                    && existing_parent != &parent
                {
                    return;
                }
                parent_sets
                    .entry(parent.clone())
                    .or_default()
                    .insert(child.clone());
                child_to_parent.insert(child, parent);
            }
            _ => {
                related_sets
                    .entry(source_key.clone())
                    .or_default()
                    .insert((target_key, dep_type));
            }
        }
    }

    fn recompute_states(&mut self) {
        let mut keys: Vec<BeadKey> = self.beads.keys().cloned().collect();
        keys.sort();

        // Pass 1: closed status, blockers, readiness, needs_you, own timestamp.
        let mut closed_map: HashMap<BeadKey, bool> = HashMap::with_capacity(keys.len());
        let mut blocked_map: HashMap<BeadKey, bool> = HashMap::with_capacity(keys.len());

        for key in &keys {
            let bead = &self.beads[key];
            let category = self.status_category(&key.project_id, &bead.status);
            let is_closed = category == StatusCategory::Done;
            closed_map.insert(key.clone(), is_closed);

            let unmet_blockers: Vec<BeadKey> = self
                .blocked_by
                .get(key)
                .map(|blockers| {
                    blockers
                        .iter()
                        .filter(|blocker_key| {
                            self.beads.get(*blocker_key).is_some_and(|b| {
                                !self.is_closed_status(&blocker_key.project_id, &b.status)
                            })
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();

            let status_is_blocked = bead.status.trim().eq_ignore_ascii_case("blocked");
            let is_blocked = !is_closed && (status_is_blocked || !unmet_blockers.is_empty());
            blocked_map.insert(key.clone(), is_blocked);

            let is_ready = category == StatusCategory::Active && !is_blocked;
            let needs_you = !is_closed && has_needs_you_label(&bead.labels);
            let effective_updated_at = parse_rfc3339(&bead.updated_at)
                .or_else(|| bead.created_at.as_deref().and_then(parse_rfc3339));

            self.computed.insert(
                key.clone(),
                ComputedBeadState {
                    is_closed,
                    is_blocked,
                    is_ready,
                    needs_you,
                    unmet_blockers,
                    downstream_waiting_count: 0,
                    epic_progress: None,
                    blocked_children_count: 0,
                    effective_updated_at,
                },
            );
        }

        // Pass 2: transitive downstream waiting count (blast radius), epic progress,
        // and blocked children count.
        for key in &keys {
            let downstream_waiting_count = self.count_downstream_waiting(key, &closed_map);
            let (epic_progress, blocked_children_count) =
                self.compute_epic_metrics(key, &closed_map, &blocked_map);

            if let Some(state) = self.computed.get_mut(key) {
                state.downstream_waiting_count = downstream_waiting_count;
                state.epic_progress = epic_progress;
                state.blocked_children_count = blocked_children_count;
            }
        }
    }

    fn count_downstream_waiting(
        &self,
        root: &BeadKey,
        closed_map: &HashMap<BeadKey, bool>,
    ) -> usize {
        if closed_map.get(root).copied().unwrap_or(false) {
            return 0;
        }

        let mut visited: HashSet<BeadKey> = HashSet::new();
        let mut queue: VecDeque<BeadKey> = VecDeque::new();
        visited.insert(root.clone());

        if let Some(direct) = self.blocks_downstream.get(root) {
            for dep in direct {
                if !closed_map.get(dep).copied().unwrap_or(false) && visited.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }

        let mut count = 0usize;
        while let Some(current) = queue.pop_front() {
            count += 1;
            if let Some(next_list) = self.blocks_downstream.get(&current) {
                for next in next_list {
                    if !closed_map.get(next).copied().unwrap_or(false)
                        && visited.insert(next.clone())
                    {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
        count
    }

    fn compute_epic_metrics(
        &self,
        key: &BeadKey,
        closed_map: &HashMap<BeadKey, bool>,
        blocked_map: &HashMap<BeadKey, bool>,
    ) -> (Option<(usize, usize)>, usize) {
        if let Some(children) = self.parent_to_children.get(key)
            && !children.is_empty()
        {
            let mut closed_count = 0usize;
            let mut blocked_count = 0usize;
            for child in children {
                if closed_map.get(child).copied().unwrap_or(false) {
                    closed_count += 1;
                }
                if blocked_map.get(child).copied().unwrap_or(false) {
                    blocked_count += 1;
                }
            }
            return (Some((closed_count, children.len())), blocked_count);
        }

        let bead = &self.beads[key];
        let fallback_progress = bead
            .epic_total_children
            .filter(|&total| total > 0)
            .map(|total| (bead.epic_closed_children.unwrap_or(0), total));
        (fallback_progress, 0)
    }

    fn visible_key_set(&self, filter: &QueryFilter, config: &AppConfig) -> HashSet<BeadKey> {
        let subtree_scope = filter
            .epic_subtree_root
            .as_ref()
            .map(|root| self.subtree_keys(root));

        let needle = filter.search_query.trim().to_ascii_lowercase();

        self.beads
            .iter()
            .filter(|(key, bead)| {
                if let Some(ref allowed) = subtree_scope
                    && !allowed.contains(*key)
                {
                    return false;
                }
                self.matches_filter(key, bead, filter, &needle, config)
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    fn matches_filter(
        &self,
        key: &BeadKey,
        bead: &Bead,
        filter: &QueryFilter,
        search_needle: &str,
        config: &AppConfig,
    ) -> bool {
        if let ProjectScope::SingleProject(ref proj) = filter.project_scope
            && key.project_id != *proj
        {
            return false;
        }

        let is_closed = self
            .computed
            .get(key)
            .map(|c| c.is_closed)
            .unwrap_or_else(|| self.is_closed_status(&key.project_id, &bead.status));

        if !filter.show_archived && is_archived(bead) {
            return false;
        }

        if filter.hide_closed && is_closed {
            return false;
        }

        match &filter.status {
            StatusFilter::All => {}
            StatusFilter::OpenOnly => {
                if is_closed {
                    return false;
                }
            }
            StatusFilter::Specific(statuses) => {
                if !statuses.is_empty()
                    && !statuses
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(bead.status.trim()))
                {
                    return false;
                }
            }
        }

        if !filter.priorities.is_empty() && !filter.priorities.contains(&bead.priority) {
            return false;
        }

        if !filter.issue_types.is_empty() {
            let issue_type = bead.issue_type.as_deref().unwrap_or("");
            if !filter
                .issue_types
                .iter()
                .any(|t| t.eq_ignore_ascii_case(issue_type.trim()))
            {
                return false;
            }
        }

        if !filter.labels.is_empty()
            && !filter.labels.iter().any(|wanted| {
                bead.labels
                    .iter()
                    .any(|actual| actual.eq_ignore_ascii_case(wanted.trim()))
            })
        {
            return false;
        }

        match filter.origin {
            OriginFilter::All => {}
            OriginFilter::Human => {
                if !is_human_bead(bead, config) {
                    return false;
                }
            }
            OriginFilter::Agent => {
                if is_human_bead(bead, config) {
                    return false;
                }
            }
        }

        search_needle.is_empty() || matches_search(key, bead, search_needle, filter.search_scope)
    }

    /// Compute the effective sort timestamp per visible bead, bubbling up the maximum
    /// updated timestamp from visible descendants when sorting by `SortOrder::Updated`.
    fn build_visible_sort_timestamps(
        &self,
        visible: &HashSet<BeadKey>,
        sort: SortOrder,
    ) -> HashMap<BeadKey, Option<DateTime<Utc>>> {
        let mut cache: HashMap<BeadKey, Option<DateTime<Utc>>> =
            HashMap::with_capacity(visible.len());

        if sort != SortOrder::Updated {
            for key in visible {
                let ts = self.computed.get(key).and_then(|c| c.effective_updated_at);
                cache.insert(key.clone(), ts);
            }
            return cache;
        }

        for key in visible {
            if !cache.contains_key(key) {
                let mut visiting = HashSet::new();
                self.resolve_bubbled_updated_at(key, visible, &mut visiting, &mut cache);
            }
        }
        cache
    }

    fn resolve_bubbled_updated_at(
        &self,
        key: &BeadKey,
        visible: &HashSet<BeadKey>,
        visiting: &mut HashSet<BeadKey>,
        cache: &mut HashMap<BeadKey, Option<DateTime<Utc>>>,
    ) -> Option<DateTime<Utc>> {
        if let Some(cached) = cache.get(key) {
            return *cached;
        }
        if !visiting.insert(key.clone()) {
            return self.computed.get(key).and_then(|c| c.effective_updated_at);
        }

        let mut best = self.computed.get(key).and_then(|c| c.effective_updated_at);

        if let Some(children) = self.parent_to_children.get(key) {
            for child in children {
                if !visible.contains(child) {
                    continue;
                }
                let child_ts = self.resolve_bubbled_updated_at(child, visible, visiting, cache);
                if let Some(ts) = child_ts {
                    best = Some(match best {
                        Some(current) => current.max(ts),
                        None => ts,
                    });
                }
            }
        }

        visiting.remove(key);
        cache.insert(key.clone(), best);
        best
    }

    fn compare_keys(
        &self,
        a: &BeadKey,
        b: &BeadKey,
        sort: SortOrder,
        updated_cache: &HashMap<BeadKey, Option<DateTime<Utc>>>,
    ) -> std::cmp::Ordering {
        let bead_a = &self.beads[a];
        let bead_b = &self.beads[b];
        let upd_a = updated_cache.get(a).copied().flatten();
        let upd_b = updated_cache.get(b).copied().flatten();

        let ord = match sort {
            SortOrder::Priority => bead_a
                .priority
                .cmp(&bead_b.priority)
                .then_with(|| cmp_opt_dt_desc(upd_a, upd_b)),
            SortOrder::Updated => {
                cmp_opt_dt_desc(upd_a, upd_b).then_with(|| bead_a.priority.cmp(&bead_b.priority))
            }
            SortOrder::Created => {
                let cr_a = bead_a.created_at.as_deref().and_then(parse_rfc3339);
                let cr_b = bead_b.created_at.as_deref().and_then(parse_rfc3339);
                cmp_opt_dt_desc(cr_a, cr_b).then_with(|| bead_a.priority.cmp(&bead_b.priority))
            }
            SortOrder::Status => {
                let rank_a = self.status_sort_rank(a);
                let rank_b = self.status_sort_rank(b);
                rank_a
                    .cmp(&rank_b)
                    .then_with(|| bead_a.priority.cmp(&bead_b.priority))
                    .then_with(|| cmp_opt_dt_desc(upd_a, upd_b))
            }
        };

        ord.then_with(|| a.cmp(b))
    }

    fn status_sort_rank(&self, key: &BeadKey) -> u8 {
        let bead = &self.beads[key];
        let category = self.status_category(&key.project_id, &bead.status);
        let computed = self.computed.get(key);
        let is_blocked = computed.is_some_and(|c| c.is_blocked);
        let needs_you = computed.is_some_and(|c| c.needs_you);
        let is_closed = computed.is_some_and(|c| c.is_closed) || category == StatusCategory::Done;

        if is_closed {
            4
        } else if needs_you || (category == StatusCategory::Wip && !is_blocked) {
            0
        } else if is_blocked {
            2
        } else if category == StatusCategory::Frozen {
            3
        } else {
            1
        }
    }
}

/// Format an RFC3339 timestamp relative to `now` (e.g. `<1m ago`, `14m ago`, `2h ago`, `3d ago`, `in 2d`).
pub fn format_relative_age(ts: &str, now: DateTime<Utc>) -> String {
    let Some(dt) = parse_rfc3339(ts) else {
        return String::new();
    };
    let delta = now.signed_duration_since(dt);
    let secs = delta.num_seconds();

    if secs >= 0 {
        format_span(secs, false)
    } else {
        format_span(secs.unsigned_abs() as i64, true)
    }
}

fn format_span(secs: i64, is_future: bool) -> String {
    let unit = if secs < 60 {
        "<1m".to_owned()
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else if secs < 2_592_000 {
        format!("{}d", secs / 86_400)
    } else if secs < 31_536_000 {
        format!("{}mo", (secs / 2_592_000).max(1))
    } else {
        format!("{}y", (secs / 31_536_000).max(1))
    };

    if is_future {
        format!("in {unit}")
    } else {
        format!("{unit} ago")
    }
}

pub(crate) fn parse_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn cmp_opt_dt_desc(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

pub(crate) fn normalize_dep_type(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace('_', "-")
}

fn has_needs_you_label(labels: &[String]) -> bool {
    labels.iter().any(|label| {
        let lower = label.trim().to_ascii_lowercase();
        lower == "human" || lower == "human-question"
    })
}

fn is_archived(bead: &Bead) -> bool {
    let status = bead.status.trim();
    if status.eq_ignore_ascii_case("tombstone") || status.eq_ignore_ascii_case("archived") {
        return true;
    }
    bead.labels
        .iter()
        .any(|l| l.trim().eq_ignore_ascii_case("archived"))
}

fn is_human_bead(bead: &Bead, config: &AppConfig) -> bool {
    if let Some(owner) = bead.owner.as_deref()
        && !owner.trim().is_empty()
    {
        return config.is_human_actor(owner);
    }
    if let Some(assignee) = bead.assignee.as_deref()
        && !assignee.trim().is_empty()
    {
        return config.is_human_actor(assignee);
    }
    false
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle)
}

fn matches_search(key: &BeadKey, bead: &Bead, needle: &str, scope: SearchScope) -> bool {
    match scope {
        SearchScope::Id => contains_ci(&bead.id, needle) || contains_ci(&key.project_id, needle),
        SearchScope::Title => contains_ci(&bead.title, needle),
        SearchScope::Description => bead
            .description
            .as_deref()
            .is_some_and(|d| contains_ci(d, needle)),
        SearchScope::Notes => bead
            .notes
            .as_deref()
            .is_some_and(|n| contains_ci(n, needle)),
        SearchScope::All => {
            contains_ci(&bead.id, needle)
                || contains_ci(&key.project_id, needle)
                || contains_ci(&bead.title, needle)
                || bead
                    .description
                    .as_deref()
                    .is_some_and(|d| contains_ci(d, needle))
                || bead
                    .notes
                    .as_deref()
                    .is_some_and(|n| contains_ci(n, needle))
                || bead
                    .design
                    .as_deref()
                    .is_some_and(|d| contains_ci(d, needle))
                || bead
                    .acceptance_criteria
                    .as_deref()
                    .is_some_and(|a| contains_ci(a, needle))
                || bead.labels.iter().any(|l| contains_ci(l, needle))
        }
    }
}
