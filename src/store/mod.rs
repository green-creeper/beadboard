//! In-memory multi-project store, graph index, filters, and layout engine.

pub mod graph;
pub mod knowledge;
pub mod layout;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};

use crate::beads::client::normalize_dep_id;
use crate::beads::types::{
    Bead, BeadKey, JournalEvent, KnowledgeSnapshot, KvEntry, MemoryEntry, MemoryKey, RawDep,
    StatusCategory, StatusDef,
};
use crate::beads::watcher::RepoHealth;
use crate::config::ProjectConfig;

pub use graph::{
    ComputedBeadState, FlatTreeRow, GraphIndex, OriginFilter, ProjectScope, QueryFilter,
    SearchScope, SortOrder, StatusFilter, format_relative_age,
};

/// In-memory snapshot for a single connected Beads repository.
#[derive(Clone, Debug)]
pub struct ProjectSnapshot {
    pub config: ProjectConfig,
    pub health: RepoHealth,
    pub beads: HashMap<String, Bead>,
    pub statuses: Vec<StatusDef>,
    pub types: Vec<String>,
    pub last_loaded_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub memories: BTreeMap<String, MemoryEntry>,
    pub kv_entries: BTreeMap<String, KvEntry>,
    pub memory_budget_chars: Option<usize>,
    pub memories_synced_at: Option<DateTime<Utc>>,
    pub memories_error: Option<String>,
}

/// Aggregated status counts for sidebar badges and top filter summaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub total: usize,
    pub open: usize,
    pub ready: usize,
    pub in_progress: usize,
    pub blocked: usize,
    pub deferred: usize,
    pub closed: usize,
    pub needs_you: usize,
}

/// GPUI-friendly unified in-memory state across all connected Beads repositories.
#[derive(Clone, Debug, Default)]
pub struct UnifiedStore {
    projects: HashMap<String, ProjectSnapshot>,
    pending_health: HashMap<String, RepoHealth>,
    index: GraphIndex,
    recently_unblocked: HashMap<BeadKey, DateTime<Utc>>,
}

impl UnifiedStore {
    /// Create an empty multi-project store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Access all loaded project snapshots keyed by `project_id`.
    pub fn projects(&self) -> &HashMap<String, ProjectSnapshot> {
        &self.projects
    }

    /// Look up a single project snapshot by `project_id`.
    pub fn project(&self, project_id: &str) -> Option<&ProjectSnapshot> {
        self.projects.get(project_id)
    }

    /// Borrow the current cross-project `GraphIndex`.
    pub fn index(&self) -> &GraphIndex {
        &self.index
    }

    /// Borrow the map of beads that recently transitioned from blocked to ready.
    pub fn recently_unblocked(&self) -> &HashMap<BeadKey, DateTime<Utc>> {
        &self.recently_unblocked
    }

    /// Remove entries from `recently_unblocked` older than `max_age` relative to `now`.
    pub fn prune_recently_unblocked(&mut self, now: DateTime<Utc>, max_age: Duration) {
        self.recently_unblocked
            .retain(|_, &mut ts| now.signed_duration_since(ts) <= max_age);
    }

    /// Insert or replace a full project snapshot and rebuild the cross-project `GraphIndex`.
    pub fn upsert_project_snapshot(
        &mut self,
        config: ProjectConfig,
        beads: Vec<Bead>,
        statuses: Vec<StatusDef>,
        types: Vec<String>,
        loaded_at: DateTime<Utc>,
    ) {
        let project_id = config.id.clone();
        let existing = self.projects.get(&project_id);
        let existing_health = existing
            .map(|p| p.health.clone())
            .or_else(|| self.pending_health.remove(&project_id))
            .unwrap_or(RepoHealth::Polling { reason: None });
        let memories = existing.map(|p| p.memories.clone()).unwrap_or_default();
        let kv_entries = existing.map(|p| p.kv_entries.clone()).unwrap_or_default();
        let memory_budget_chars = existing.and_then(|p| p.memory_budget_chars);
        let memories_synced_at = existing.and_then(|p| p.memories_synced_at);
        let memories_error = existing.and_then(|p| p.memories_error.clone());
        let last_error = match &existing_health {
            RepoHealth::Error(msg) => Some(msg.clone()),
            _ => None,
        };

        let mut bead_map = HashMap::with_capacity(beads.len());
        for mut bead in beads {
            if bead.id.is_empty() {
                continue;
            }
            bead.normalize_parent();
            bead_map.insert(bead.id.clone(), bead);
        }

        self.projects.insert(
            project_id,
            ProjectSnapshot {
                config,
                health: existing_health,
                beads: bead_map,
                statuses,
                types,
                last_loaded_at: Some(loaded_at),
                last_error,
                memories,
                kv_entries,
                memory_budget_chars,
                memories_synced_at,
                memories_error,
            },
        );

        self.rebuild_index(loaded_at);
    }

    /// Replace a project's cached memories and KV entries without rebuilding the issue graph index.
    pub fn upsert_project_memories(
        &mut self,
        project_id: &str,
        snapshot: KnowledgeSnapshot,
        budget_chars: Option<usize>,
        synced_at: DateTime<Utc>,
    ) {
        let Some(project) = self.projects.get_mut(project_id) else {
            return;
        };
        project.memories = snapshot
            .memories
            .into_iter()
            .map(|entry| (entry.key.clone(), entry))
            .collect();
        project.kv_entries = snapshot
            .kv_entries
            .into_iter()
            .map(|entry| (entry.key.clone(), entry))
            .collect();
        project.memory_budget_chars = budget_chars;
        project.memories_synced_at = Some(synced_at);
        project.memories_error = None;
    }

    /// Record or clear the most recent memories sync error while preserving cached entries.
    pub fn set_project_memories_error(&mut self, project_id: &str, err: Option<String>) {
        if let Some(project) = self.projects.get_mut(project_id) {
            project.memories_error = err;
        }
    }

    /// Insert or update a single cached memory entry without rebuilding the issue graph index.
    pub fn upsert_memory(&mut self, project_id: &str, entry: MemoryEntry) {
        if let Some(project) = self.projects.get_mut(project_id) {
            project.memories.insert(entry.key.clone(), entry);
        }
    }

    /// Remove a single cached memory entry by key without rebuilding the issue graph index.
    pub fn remove_memory(&mut self, project_id: &str, key: &str) -> bool {
        self.projects
            .get_mut(project_id)
            .is_some_and(|project| project.memories.remove(key).is_some())
    }

    /// Look up a cached memory entry across all loaded projects.
    pub fn get_memory(&self, key: &MemoryKey) -> Option<&MemoryEntry> {
        self.projects
            .get(&key.project_id)
            .and_then(|project| project.memories.get(&key.key))
    }

    /// Count cached memories for a single project.
    pub fn memory_count(&self, project_id: &str) -> usize {
        self.projects
            .get(project_id)
            .map(|project| project.memories.len())
            .unwrap_or(0)
    }

    /// Count cached memories across all loaded projects.
    pub fn total_memory_count(&self) -> usize {
        self.projects
            .values()
            .map(|project| project.memories.len())
            .sum()
    }

    /// Count cached non-memory KV entries for a single project.
    pub fn kv_count(&self, project_id: &str) -> usize {
        self.projects
            .get(project_id)
            .map(|project| project.kv_entries.len())
            .unwrap_or(0)
    }

    /// Count cached non-memory KV entries across all loaded projects.
    pub fn total_kv_count(&self) -> usize {
        self.projects
            .values()
            .map(|project| project.kv_entries.len())
            .sum()
    }

    /// Sum `key.len() + value.len()` across all cached memories in a project.
    pub fn project_corpus_bytes(&self, project_id: &str) -> usize {
        self.projects
            .get(project_id)
            .map(|project| {
                project
                    .memories
                    .values()
                    .map(MemoryEntry::corpus_bytes)
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Returns `true` if a project's memories have never synced or are older than `max_age`.
    pub fn is_memories_stale(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
        max_age: Duration,
    ) -> bool {
        let Some(synced_at) = self
            .projects
            .get(project_id)
            .and_then(|project| project.memories_synced_at)
        else {
            return true;
        };
        now.signed_duration_since(synced_at) > max_age
    }

    /// Update the live/polling/error health state for a project.
    pub fn set_project_health(&mut self, project_id: &str, health: RepoHealth) {
        if let Some(snapshot) = self.projects.get_mut(project_id) {
            self.pending_health.remove(project_id);
            match &health {
                RepoHealth::Error(msg) => snapshot.last_error = Some(msg.clone()),
                RepoHealth::Live => snapshot.last_error = None,
                RepoHealth::Polling { .. } | RepoHealth::Syncing => {}
            }
            snapshot.health = health;
        } else {
            self.pending_health.insert(project_id.to_owned(), health);
        }
    }

    /// Remove a project snapshot and rebuild the `GraphIndex`.
    pub fn remove_project(&mut self, project_id: &str) -> Option<ProjectSnapshot> {
        self.pending_health.remove(project_id);
        let removed = self.projects.remove(project_id)?;
        self.recently_unblocked
            .retain(|k, _| k.project_id != project_id);
        self.rebuild_index(Utc::now());
        Some(removed)
    }

    /// Look up a normalized bead across all loaded projects.
    pub fn get_bead(&self, key: &BeadKey) -> Option<&Bead> {
        self.index.get_bead(key)
    }

    /// Look up computed readiness/epic metadata for a bead.
    pub fn get_computed(&self, key: &BeadKey) -> Option<&ComputedBeadState> {
        self.index.get_computed(key)
    }

    /// Return all non-closed beads flagged for human attention (`human` / `human-question`),
    /// sorted by downstream blast radius (desc), priority (asc), then `BeadKey`.
    pub fn all_needs_you(&self) -> Vec<BeadKey> {
        let mut keys: Vec<BeadKey> = self
            .index
            .computed
            .iter()
            .filter(|(_, state)| state.needs_you)
            .map(|(key, _)| key.clone())
            .collect();

        keys.sort_by(|a, b| {
            let ca = &self.index.computed[a];
            let cb = &self.index.computed[b];
            let ba = self.index.get_bead(a);
            let bb = self.index.get_bead(b);

            cb.downstream_waiting_count
                .cmp(&ca.downstream_waiting_count)
                .then_with(|| {
                    ba.map(|x| x.priority)
                        .unwrap_or(u8::MAX)
                        .cmp(&bb.map(|x| x.priority).unwrap_or(u8::MAX))
                })
                .then_with(|| a.cmp(b))
        });
        keys
    }

    /// Compute status counts for a single project.
    pub fn project_counts(&self, project_id: &str) -> StatusCounts {
        let mut counts = StatusCounts::default();
        for (key, bead) in self.index.iter() {
            if key.project_id != project_id {
                continue;
            }
            self.accumulate_count(&mut counts, key, bead);
        }
        counts
    }

    /// Compute aggregated status counts across all loaded projects.
    pub fn aggregate_counts(&self) -> StatusCounts {
        let mut counts = StatusCounts::default();
        for (key, bead) in self.index.iter() {
            self.accumulate_count(&mut counts, key, bead);
        }
        counts
    }

    /// Incrementally apply a single `JournalEvent` for `project_id` and refresh `GraphIndex`.
    ///
    /// Returns `true` if the event mutated in-memory state.
    pub fn apply_journal_event(&mut self, project_id: &str, event: &JournalEvent) -> bool {
        let Some(snapshot) = self.projects.get_mut(project_id) else {
            return false;
        };

        let op = event.op.trim().to_ascii_lowercase();
        let target_id = if !event.issue_id.trim().is_empty() {
            event.issue_id.trim().to_owned()
        } else {
            event
                .issue
                .as_ref()
                .map(|i| i.id.trim().to_owned())
                .unwrap_or_default()
        };

        let mut changed = false;

        match op.as_str() {
            "create" | "created" | "add" => {
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                } else if !target_id.is_empty() && !snapshot.beads.contains_key(&target_id) {
                    snapshot.beads.insert(
                        target_id.clone(),
                        Bead {
                            id: target_id,
                            status: "open".to_owned(),
                            updated_at: event.ts.clone(),
                            ..Default::default()
                        },
                    );
                    changed = true;
                }
            }
            "update" | "updated" | "edit" => {
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                } else if let Some(existing) = snapshot.beads.get_mut(&target_id)
                    && !event.ts.is_empty()
                {
                    existing.updated_at = event.ts.clone();
                    changed = true;
                }
            }
            "close" | "closed" => {
                if let Some(mut bead) = event.issue.clone() {
                    if bead.status.trim().is_empty() {
                        bead.status = "closed".to_owned();
                    }
                    if bead.closed_at.is_none() && !event.ts.is_empty() {
                        bead.closed_at = Some(event.ts.clone());
                    }
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                } else if let Some(existing) = snapshot.beads.get_mut(&target_id) {
                    existing.status = "closed".to_owned();
                    if !event.ts.is_empty() {
                        existing.closed_at = Some(event.ts.clone());
                        existing.updated_at = event.ts.clone();
                    }
                    changed = true;
                }
            }
            "reopen" | "reopened" => {
                if let Some(mut bead) = event.issue.clone() {
                    if bead.status.trim().is_empty() {
                        bead.status = "open".to_owned();
                    }
                    bead.closed_at = None;
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                } else if let Some(existing) = snapshot.beads.get_mut(&target_id) {
                    existing.status = "open".to_owned();
                    existing.closed_at = None;
                    if !event.ts.is_empty() {
                        existing.updated_at = event.ts.clone();
                    }
                    changed = true;
                }
            }
            "claim" | "claimed" => {
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                } else if let Some(existing) = snapshot.beads.get_mut(&target_id) {
                    existing.status = "in_progress".to_owned();
                    if let Some(ref actor) = event.actor
                        && !actor.trim().is_empty()
                    {
                        existing.assignee = Some(actor.clone());
                    }
                    if existing.started_at.is_none() && !event.ts.is_empty() {
                        existing.started_at = Some(event.ts.clone());
                    }
                    if !event.ts.is_empty() {
                        existing.updated_at = event.ts.clone();
                    }
                    changed = true;
                }
            }
            "comment" | "comment_add" | "commented" => {
                let incoming_comment_count =
                    event.issue.as_ref().map(|i| i.comment_count).unwrap_or(0);
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                }
                if incoming_comment_count == 0
                    && let Some(existing) = snapshot.beads.get_mut(&target_id)
                {
                    existing.comment_count = existing.comment_count.saturating_add(1);
                    if event.issue.is_none() && !event.ts.is_empty() {
                        existing.updated_at = event.ts.clone();
                    }
                    changed = true;
                }
            }
            "dep_add" | "dependency_add" | "dep_added" => {
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                }
                if let Some(ref dep) = event.dep
                    && let Some(existing) = snapshot.beads.get_mut(&target_id)
                {
                    let target = normalize_dep_id(&dep.target);
                    let dep_type = graph::normalize_dep_type(&dep.kind);
                    if !target.is_empty() && target != target_id && !dep_type.is_empty() {
                        let already_present = existing.dependencies.iter().any(|d| {
                            graph::normalize_dep_type(&d.dep_type) == dep_type
                                && normalize_dep_id(&d.depends_on_id) == target
                        });
                        if !already_present {
                            existing.dependencies.push(RawDep {
                                issue_id: Some(target_id.clone()),
                                depends_on_id: target.clone(),
                                dep_type: dep_type.clone(),
                                title: None,
                                status: None,
                                priority: None,
                            });
                            if dep_type == "parent-child" {
                                existing.parent = Some(target);
                            }
                            if event.issue.is_none() && !event.ts.is_empty() {
                                existing.updated_at = event.ts.clone();
                            }
                            changed = true;
                        }
                    }
                }
            }
            "dep_remove" | "dependency_remove" | "dep_removed" => {
                if let Some(bead) = event.issue.clone() {
                    changed |=
                        upsert_journal_issue(&mut snapshot.beads, &target_id, bead, &event.ts);
                }
                if let Some(ref dep) = event.dep
                    && let Some(existing) = snapshot.beads.get_mut(&target_id)
                {
                    let target = normalize_dep_id(&dep.target);
                    let dep_type = graph::normalize_dep_type(&dep.kind);
                    let before_len = existing.dependencies.len();
                    existing.dependencies.retain(|d| {
                        let same_target = normalize_dep_id(&d.depends_on_id) == target;
                        let same_type = dep_type.is_empty()
                            || graph::normalize_dep_type(&d.dep_type) == dep_type;
                        !(same_target && same_type)
                    });
                    let mut dep_changed = existing.dependencies.len() != before_len;
                    if (dep_type == "parent-child" || dep_type.is_empty())
                        && existing
                            .parent
                            .as_deref()
                            .is_some_and(|p| normalize_dep_id(p) == target)
                    {
                        existing.parent = None;
                        dep_changed = true;
                    }
                    if dep_changed {
                        if event.issue.is_none() && !event.ts.is_empty() {
                            existing.updated_at = event.ts.clone();
                        }
                        changed = true;
                    }
                }
            }
            "delete" | "deleted" | "remove" => {
                if snapshot.beads.remove(&target_id).is_some() {
                    changed = true;
                }
            }
            _ => {
                tracing::debug!(
                    project_id,
                    op = event.op,
                    seq = event.seq,
                    "Ignoring unrecognized journal event op"
                );
            }
        }

        if changed {
            self.rebuild_index(Utc::now());
        }

        changed
    }

    fn accumulate_count(&self, counts: &mut StatusCounts, key: &BeadKey, bead: &Bead) {
        counts.total += 1;
        let Some(state) = self.index.get_computed(key) else {
            return;
        };
        if state.is_closed {
            counts.closed += 1;
            return;
        }
        counts.open += 1;
        if state.needs_you {
            counts.needs_you += 1;
        }
        if state.is_blocked {
            counts.blocked += 1;
            return;
        }
        if state.is_ready {
            counts.ready += 1;
            return;
        }
        match self.index.status_category(&key.project_id, &bead.status) {
            StatusCategory::Wip => counts.in_progress += 1,
            StatusCategory::Frozen => counts.deferred += 1,
            StatusCategory::Active => counts.ready += 1,
            StatusCategory::Done => counts.closed += 1,
        }
    }

    fn rebuild_index(&mut self, transition_ts: DateTime<Utc>) {
        let prev_blocked: HashSet<BeadKey> = self
            .index
            .computed
            .iter()
            .filter(|(_, state)| state.is_blocked)
            .map(|(key, _)| key.clone())
            .collect();

        let mut all_beads = HashMap::new();
        let mut statuses_by_project = HashMap::new();

        for (project_id, snapshot) in &self.projects {
            statuses_by_project.insert(project_id.clone(), snapshot.statuses.clone());
            for (id, bead) in &snapshot.beads {
                all_beads.insert(BeadKey::new(project_id, id), bead.clone());
            }
        }

        let next_index = GraphIndex::build(all_beads, statuses_by_project);

        // Drop stale unblock markers for deleted, closed, or re-blocked beads.
        self.recently_unblocked.retain(|key, _| {
            next_index
                .get_computed(key)
                .is_some_and(|state| state.is_ready)
        });

        // Record newly unblocked transitions (`is_blocked == true` -> `is_ready == true`).
        for key in prev_blocked {
            if next_index
                .get_computed(&key)
                .is_some_and(|state| state.is_ready)
            {
                self.recently_unblocked.insert(key, transition_ts);
            }
        }

        self.index = next_index;
    }
}

/// Merge an incoming journal `issue` payload into an existing cached `Bead`,
/// updating scalar fields while preserving relation/aggregate metadata omitted
/// by `bd 1.4.0` journal records.
fn merge_journal_issue(existing: &Bead, mut incoming: Bead) -> Bead {
    incoming.normalize_parent();
    if incoming.dependencies.is_empty() {
        incoming.dependencies = existing.dependencies.clone();
    }
    if incoming.dependents.is_empty() {
        incoming.dependents = existing.dependents.clone();
    }
    if incoming
        .parent
        .as_deref()
        .is_none_or(|p| p.trim().is_empty())
    {
        incoming.parent = existing.parent.clone();
    }
    if incoming.comment_count == 0 {
        incoming.comment_count = existing.comment_count;
    }
    if !incoming.comments_omitted {
        incoming.comments_omitted = existing.comments_omitted;
    }
    if incoming.epic_total_children.is_none() {
        incoming.epic_total_children = existing.epic_total_children;
    }
    if incoming.epic_closed_children.is_none() {
        incoming.epic_closed_children = existing.epic_closed_children;
    }
    incoming.normalize_parent();
    incoming
}

fn upsert_journal_issue(
    beads: &mut HashMap<String, Bead>,
    target_id: &str,
    mut bead: Bead,
    event_ts: &str,
) -> bool {
    if bead.id.is_empty() {
        bead.id = target_id.to_owned();
    }
    if bead.updated_at.is_empty() && !event_ts.is_empty() {
        bead.updated_at = event_ts.to_owned();
    }
    if bead.id.is_empty() {
        return false;
    }
    let merged = match beads.get(&bead.id) {
        Some(existing) => merge_journal_issue(existing, bead),
        None => {
            bead.normalize_parent();
            bead
        }
    };
    beads.insert(merged.id.clone(), merged);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::JournalDep;
    use crate::config::{AppConfig, ProjectColor};
    use std::path::PathBuf;

    fn make_project(id: &str, name: &str, color: ProjectColor) -> ProjectConfig {
        ProjectConfig {
            id: id.to_owned(),
            name: name.to_owned(),
            path: PathBuf::from(format!("/tmp/{id}")),
            color,
            pinned: false,
            enabled: true,
            prefix: Some(id.to_owned()),
        }
    }

    fn make_bead(id: &str, title: &str, status: &str, priority: u8, updated_at: &str) -> Bead {
        Bead {
            id: id.to_owned(),
            title: title.to_owned(),
            status: status.to_owned(),
            priority,
            updated_at: updated_at.to_owned(),
            ..Default::default()
        }
    }

    fn blocks_dep(blocker_id: &str) -> RawDep {
        RawDep {
            issue_id: None,
            depends_on_id: blocker_id.to_owned(),
            dep_type: "blocks".to_owned(),
            title: None,
            status: None,
            priority: None,
        }
    }

    #[test]
    fn tree_rows_expanded_collapsed_and_epic_subtree_drilldown() {
        let mut epic = make_bead("epic-1", "Epic One", "open", 1, "2026-01-01T10:00:00Z");
        epic.issue_type = Some("epic".into());

        let mut child_a = make_bead("task-a", "Child A", "open", 0, "2026-01-01T11:00:00Z");
        child_a.parent = Some("epic-1".into());

        let mut child_b = make_bead("task-b", "Child B", "closed", 2, "2026-01-01T09:00:00Z");
        child_b.parent = Some("epic-1".into());

        let mut grandchild = make_bead("task-a1", "Grandchild", "open", 1, "2026-01-01T12:00:00Z");
        grandchild.parent = Some("task-a".into());

        let other = make_bead("other-1", "Other Root", "open", 2, "2026-01-01T08:00:00Z");

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("p1", "Project 1", ProjectColor::Indigo),
            vec![epic, child_a, child_b, grandchild, other],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let cfg = AppConfig::default();
        let filter = QueryFilter::default();

        // Collapsed: only root nodes visible.
        let expanded = HashSet::new();
        let collapsed_rows =
            store
                .index()
                .build_tree_rows(&filter, SortOrder::Priority, &expanded, &cfg);
        assert_eq!(collapsed_rows.len(), 2);
        assert_eq!(collapsed_rows[0].key.id, "epic-1");
        assert!(collapsed_rows[0].has_children);
        assert!(!collapsed_rows[0].is_expanded);
        assert!(!collapsed_rows[0].is_last_sibling);
        assert!(collapsed_rows[0].ancestor_continuations.is_empty());
        assert_eq!(collapsed_rows[1].key.id, "other-1");
        assert!(collapsed_rows[1].is_last_sibling);

        // Expand epic-1 and task-a -> verify depths & ancestor_continuations.
        let mut expanded = HashSet::new();
        expanded.insert(BeadKey::new("p1", "epic-1"));
        expanded.insert(BeadKey::new("p1", "task-a"));
        let rows = store
            .index()
            .build_tree_rows(&filter, SortOrder::Priority, &expanded, &cfg);
        let ids: Vec<(&str, usize, bool, Vec<bool>)> = rows
            .iter()
            .map(|r| {
                (
                    r.key.id.as_str(),
                    r.depth,
                    r.is_last_sibling,
                    r.ancestor_continuations.clone(),
                )
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                ("epic-1", 0, false, vec![]),
                ("task-a", 1, false, vec![true]),
                ("task-a1", 2, true, vec![true, true]),
                ("task-b", 1, true, vec![true]),
                ("other-1", 0, true, vec![]),
            ]
        );

        // Epic subtree drill-down: only epic-1 and its descendants appear, even if epic-1 is collapsed.
        let drill = QueryFilter {
            epic_subtree_root: Some(BeadKey::new("p1", "epic-1")),
            ..Default::default()
        };
        let drill_rows =
            store
                .index()
                .build_tree_rows(&drill, SortOrder::Priority, &HashSet::new(), &cfg);
        let drill_ids: Vec<&str> = drill_rows.iter().map(|r| r.key.id.as_str()).collect();
        assert_eq!(drill_ids, vec!["epic-1", "task-a", "task-b"]);
    }

    #[test]
    fn cross_project_blocks_resolution_and_unblock_tracking() {
        let mut bead_a = make_bead("a-1", "Blocked in repo1", "open", 1, "2026-01-01T10:00:00Z");
        bead_a.dependencies.push(blocks_dep("b-1"));

        let bead_b = make_bead("b-1", "Blocker in repo2", "open", 0, "2026-01-01T09:00:00Z");

        let mut store = UnifiedStore::new();
        let now = Utc::now();
        store.upsert_project_snapshot(
            make_project("repo1", "Repo 1", ProjectColor::Indigo),
            vec![bead_a],
            Vec::new(),
            Vec::new(),
            now,
        );
        store.upsert_project_snapshot(
            make_project("repo2", "Repo 2", ProjectColor::Emerald),
            vec![bead_b],
            Vec::new(),
            Vec::new(),
            now,
        );

        let key_a = BeadKey::new("repo1", "a-1");
        let key_b = BeadKey::new("repo2", "b-1");

        let state_a = store.get_computed(&key_a).unwrap();
        assert!(state_a.is_blocked);
        assert!(!state_a.is_ready);
        assert_eq!(state_a.unmet_blockers, vec![key_b.clone()]);
        assert_eq!(
            store.get_computed(&key_b).unwrap().downstream_waiting_count,
            1
        );
        assert!(store.recently_unblocked().is_empty());

        // Close bead_b via journal event -> bead_a transitions to ready and is recorded in recently_unblocked.
        let close_ts = "2026-01-01T12:00:00Z";
        let close_event = JournalEvent {
            seq: 1,
            ts: close_ts.to_owned(),
            op: "close".to_owned(),
            issue_id: "b-1".to_owned(),
            actor: Some("agent".to_owned()),
            issue: None,
            dep: None,
            comment: None,
        };
        assert!(store.apply_journal_event("repo2", &close_event));

        let state_a_after = store.get_computed(&key_a).unwrap();
        assert!(!state_a_after.is_blocked);
        assert!(state_a_after.is_ready);
        assert!(state_a_after.unmet_blockers.is_empty());
        assert_eq!(
            store.get_computed(&key_b).unwrap().downstream_waiting_count,
            0
        );
        assert!(store.recently_unblocked().contains_key(&key_a));

        // Pruning after max_age relative to arrival time expires the highlight marker.
        let recorded_ts = *store.recently_unblocked().get(&key_a).unwrap();
        let later = recorded_ts + Duration::milliseconds(700);
        store.prune_recently_unblocked(later, Duration::milliseconds(600));
        assert!(store.recently_unblocked().is_empty());
    }

    #[test]
    fn epic_progress_and_transitive_blast_radius() {
        let mut epic = make_bead("ep-1", "Epic", "open", 1, "2026-01-01T10:00:00Z");
        epic.issue_type = Some("epic".into());

        let mut c1 = make_bead("c-1", "Closed child", "closed", 2, "2026-01-01T09:00:00Z");
        c1.parent = Some("ep-1".into());
        c1.labels.push("human".into()); // Closed -> must NOT be needs_you.

        let mut c2 = make_bead("c-2", "Root blocker", "open", 0, "2026-01-01T10:00:00Z");
        c2.parent = Some("ep-1".into());
        c2.labels.push("human-question".into());

        let mut c3 = make_bead("c-3", "Direct waiter", "open", 1, "2026-01-01T10:00:00Z");
        c3.parent = Some("ep-1".into());
        c3.dependencies.push(blocks_dep("c-2"));

        let mut c4 = make_bead(
            "c-4",
            "Transitive waiter",
            "open",
            1,
            "2026-01-01T10:00:00Z",
        );
        c4.dependencies.push(blocks_dep("c-3"));

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("p1", "P1", ProjectColor::Amber),
            vec![epic, c1, c2, c3, c4],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let ep_state = store.get_computed(&BeadKey::new("p1", "ep-1")).unwrap();
        assert_eq!(ep_state.epic_progress, Some((1, 3)));
        assert_eq!(ep_state.blocked_children_count, 1);

        let c2_state = store.get_computed(&BeadKey::new("p1", "c-2")).unwrap();
        assert!(c2_state.needs_you);
        // c-3 (direct) + c-4 (transitive)
        assert_eq!(c2_state.downstream_waiting_count, 2);

        let needs = store.all_needs_you();
        assert_eq!(needs, vec![BeadKey::new("p1", "c-2")]);

        let counts = store.project_counts("p1");
        assert_eq!(counts.total, 5);
        assert_eq!(counts.closed, 1);
        assert_eq!(counts.open, 4);
        assert_eq!(counts.blocked, 2); // c-3 and c-4
        assert_eq!(counts.ready, 2); // ep-1 and c-2
        assert_eq!(counts.needs_you, 1);
    }

    #[test]
    fn query_filters_custom_statuses_and_epic_updated_bubble_up() {
        let mut epic_old = make_bead("ep-old", "Old Epic", "open", 2, "2026-01-01T01:00:00Z");
        epic_old.issue_type = Some("epic".into());
        epic_old.owner = Some("Andrii".into());

        let mut fresh_child =
            make_bead("ch-fresh", "Fresh Child", "open", 1, "2026-01-05T12:00:00Z");
        fresh_child.parent = Some("ep-old".into());
        fresh_child.owner = Some("claude-agent".into());
        fresh_child.issue_type = Some("task".into());
        fresh_child.labels.push("backend".into());
        fresh_child.description = Some("Deep search target alpha".into());
        fresh_child.notes = Some("Note marker omega".into());

        let mut epic_mid = make_bead("ep-mid", "Mid Epic", "review", 1, "2026-01-03T00:00:00Z");
        epic_mid.issue_type = Some("epic".into());
        epic_mid.owner = Some("claude-agent".into());

        let mut closed_item = make_bead("cl-1", "Done Task", "closed", 0, "2026-01-10T00:00:00Z");
        closed_item.issue_type = Some("task".into());

        let mut deferred_item = make_bead("df-1", "Parked", "deferred", 3, "2026-01-02T00:00:00Z");
        deferred_item.issue_type = Some("bug".into());

        let custom_statuses = vec![StatusDef {
            name: "review".to_owned(),
            category: StatusCategory::Wip,
            is_custom: true,
        }];

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("p1", "P1", ProjectColor::Rose),
            vec![epic_old, fresh_child, epic_mid, closed_item, deferred_item],
            custom_statuses,
            Vec::new(),
            Utc::now(),
        );

        let cfg = AppConfig {
            human_actor: Some("Andrii".into()),
            ..Default::default()
        };

        // Hide closed + SortOrder::Updated bubbles fresh_child's Jan 5 timestamp onto ep-old, ahead of ep-mid (Jan 3).
        let mut filter = QueryFilter {
            hide_closed: true,
            ..Default::default()
        };
        let rows =
            store
                .index()
                .build_tree_rows(&filter, SortOrder::Updated, &HashSet::new(), &cfg);
        let root_ids: Vec<&str> = rows.iter().map(|r| r.key.id.as_str()).collect();
        assert_eq!(root_ids, vec!["ep-old", "ep-mid", "df-1"]);

        // SortOrder::Status puts custom Wip ("review") before Open/Ready before Deferred before Closed.
        let status_keys =
            store
                .index()
                .query_keys(&QueryFilter::default(), SortOrder::Status, &cfg);
        let status_ids: Vec<&str> = status_keys.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(status_ids[0], "ep-mid");
        assert_eq!(*status_ids.last().unwrap(), "cl-1");

        // Origin filter: Human vs Agent.
        filter = QueryFilter {
            origin: OriginFilter::Human,
            ..Default::default()
        };
        let human_ids: Vec<String> = store
            .index()
            .query_keys(&filter, SortOrder::Priority, &cfg)
            .into_iter()
            .map(|k| k.id)
            .collect();
        assert_eq!(human_ids, vec!["ep-old"]);

        // Label + priority + type + search scope checks.
        filter = QueryFilter {
            labels: vec!["BACKEND".into()],
            priorities: vec![1],
            issue_types: vec!["task".into()],
            search_query: "omega".into(),
            search_scope: SearchScope::Notes,
            ..Default::default()
        };
        let note_matches = store.index().query_keys(&filter, SortOrder::Priority, &cfg);
        assert_eq!(note_matches, vec![BeadKey::new("p1", "ch-fresh")]);

        filter.search_scope = SearchScope::Title;
        assert!(
            store
                .index()
                .query_keys(&filter, SortOrder::Priority, &cfg)
                .is_empty()
        );

        filter.search_scope = SearchScope::Description;
        filter.search_query = "target alpha".into();
        assert_eq!(
            store.index().query_keys(&filter, SortOrder::Priority, &cfg),
            vec![BeadKey::new("p1", "ch-fresh")]
        );

        filter.search_scope = SearchScope::Id;
        filter.search_query = "ch-fr".into();
        assert_eq!(
            store.index().query_keys(&filter, SortOrder::Priority, &cfg),
            vec![BeadKey::new("p1", "ch-fresh")]
        );
    }

    #[test]
    fn apply_journal_events_create_update_dep_add_dep_remove_close_delete() {
        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("p1", "P1", ProjectColor::Cyan),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        // Create two beads.
        for (seq, id) in [(1, "b-1"), (2, "b-2")] {
            let ev = JournalEvent {
                seq,
                ts: "2026-01-01T10:00:00Z".into(),
                op: "create".into(),
                issue_id: id.into(),
                actor: Some("agent".into()),
                issue: Some(make_bead(id, id, "open", 2, "2026-01-01T10:00:00Z")),
                dep: None,
                comment: None,
            };
            assert!(store.apply_journal_event("p1", &ev));
        }
        assert_eq!(store.index().len(), 2);

        // Update b-2 title and priority.
        let update_ev = JournalEvent {
            seq: 3,
            ts: "2026-01-01T10:05:00Z".into(),
            op: "update".into(),
            issue_id: "b-2".into(),
            actor: Some("human".into()),
            issue: Some(make_bead(
                "b-2",
                "Updated Title",
                "open",
                0,
                "2026-01-01T10:05:00Z",
            )),
            dep: None,
            comment: None,
        };
        assert!(store.apply_journal_event("p1", &update_ev));
        let b2 = store.get_bead(&BeadKey::new("p1", "b-2")).unwrap();
        assert_eq!(b2.title, "Updated Title");
        assert_eq!(b2.priority, 0);

        // dep_add: b-2 blocked by b-1.
        let dep_add_ev = JournalEvent {
            seq: 4,
            ts: "2026-01-01T10:06:00Z".into(),
            op: "dep_add".into(),
            issue_id: "b-2".into(),
            actor: None,
            issue: None,
            dep: Some(JournalDep {
                kind: "blocks".into(),
                target: "blocks:b-1".into(),
                metadata: None,
            }),
            comment: None,
        };
        assert!(store.apply_journal_event("p1", &dep_add_ev));
        assert!(
            store
                .get_computed(&BeadKey::new("p1", "b-2"))
                .unwrap()
                .is_blocked
        );

        // dep_remove: unblocks b-2 immediately.
        let dep_rm_ev = JournalEvent {
            seq: 5,
            ts: "2026-01-01T10:07:00Z".into(),
            op: "dep_remove".into(),
            issue_id: "b-2".into(),
            actor: None,
            issue: None,
            dep: Some(JournalDep {
                kind: "blocks".into(),
                target: "b-1".into(),
                metadata: None,
            }),
            comment: None,
        };
        assert!(store.apply_journal_event("p1", &dep_rm_ev));
        assert!(
            store
                .get_computed(&BeadKey::new("p1", "b-2"))
                .unwrap()
                .is_ready
        );
        assert!(
            store
                .recently_unblocked()
                .contains_key(&BeadKey::new("p1", "b-2"))
        );

        // close b-2.
        let close_ev = JournalEvent {
            seq: 6,
            ts: "2026-01-01T10:08:00Z".into(),
            op: "close".into(),
            issue_id: "b-2".into(),
            actor: None,
            issue: None,
            dep: None,
            comment: None,
        };
        assert!(store.apply_journal_event("p1", &close_ev));
        assert!(
            store
                .get_computed(&BeadKey::new("p1", "b-2"))
                .unwrap()
                .is_closed
        );
        assert!(
            !store
                .recently_unblocked()
                .contains_key(&BeadKey::new("p1", "b-2"))
        );

        // delete b-1.
        let delete_ev = JournalEvent {
            seq: 7,
            ts: "2026-01-01T10:09:00Z".into(),
            op: "delete".into(),
            issue_id: "b-1".into(),
            actor: None,
            issue: None,
            dep: None,
            comment: None,
        };
        assert!(store.apply_journal_event("p1", &delete_ev));
        assert!(store.get_bead(&BeadKey::new("p1", "b-1")).is_none());
        assert_eq!(store.index().len(), 1);
    }

    #[test]
    fn apply_journal_events_bd_140_partial_issue_merge_preserves_relations_and_counts() {
        let mut store = UnifiedStore::new();
        let mut seeded_epic = make_bead("prb-epic", "Seed Epic", "open", 2, "2026-01-01T10:00:00Z");
        seeded_epic.issue_type = Some("epic".into());
        seeded_epic.epic_total_children = Some(1);
        seeded_epic.epic_closed_children = Some(0);
        seeded_epic.comments_omitted = true;
        store.upsert_project_snapshot(
            make_project("p1", "P1", ProjectColor::Indigo),
            vec![seeded_epic],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let lines = [
            // create child (no parent/deps/comment_count)
            r#"{"seq":1,"ts":"2026-12-23T09:00:01Z","op":"create","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child One","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-23T09:00:01Z","updated_at":"2026-12-23T09:00:01Z"}}"#,
            // dep_add parent-child includes BOTH scalar issue AND dep
            r#"{"seq":2,"ts":"2026-12-23T09:00:02Z","op":"dep_add","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child One","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-23T09:00:01Z","updated_at":"2026-12-23T09:00:01Z"},"dep":{"kind":"parent-child","target":"prb-epic","metadata":"{}"}}"#,
            // create blocker
            r#"{"seq":3,"ts":"2026-12-23T09:00:03Z","op":"create","issue_id":"prb-blk","actor":"andrii","issue":{"id":"prb-blk","title":"Blocker","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-23T09:00:03Z","updated_at":"2026-12-23T09:00:03Z"}}"#,
            // dep_add blocks includes BOTH scalar issue (omitting parent/deps) AND dep
            r#"{"seq":4,"ts":"2026-12-23T09:00:04Z","op":"dep_add","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child One","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-23T09:00:01Z","updated_at":"2026-12-23T09:00:01Z"},"dep":{"kind":"blocks","target":"prb-blk","metadata":"{}"}}"#,
            // comment includes BOTH scalar issue (omitting comment_count/deps/parent) AND comment
            r#"{"seq":5,"ts":"2026-12-23T09:00:05Z","op":"comment","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child One","status":"open","priority":2,"issue_type":"task","created_at":"2026-12-23T09:00:01Z","updated_at":"2026-12-23T09:00:01Z"},"comment":{"id":"c-1","author":"andrii","text":"hello comment","created_at":"2026-12-23T09:00:05Z","source":"structured"}}"#,
            // update omits deps, parent, and comment_count
            r#"{"seq":6,"ts":"2026-12-23T09:00:06Z","op":"update","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child Updated","status":"open","priority":0,"issue_type":"task","created_at":"2026-12-23T09:00:01Z","updated_at":"2026-12-23T09:00:06Z"}}"#,
            // update epic omits epic_total_children/epic_closed_children/comments_omitted
            r#"{"seq":7,"ts":"2026-12-23T09:00:07Z","op":"update","issue_id":"prb-epic","actor":"andrii","issue":{"id":"prb-epic","title":"Seed Epic Updated","status":"open","priority":1,"issue_type":"epic","updated_at":"2026-12-23T09:00:07Z"}}"#,
        ];

        for line in lines {
            let ev: JournalEvent = serde_json::from_str(line).unwrap();
            assert!(store.apply_journal_event("p1", &ev));
        }

        let child_key = BeadKey::new("p1", "prb-child");
        let child = store.get_bead(&child_key).unwrap();
        assert_eq!(child.title, "Child Updated");
        assert_eq!(child.priority, 0);
        assert_eq!(child.parent.as_deref(), Some("prb-epic"));
        assert_eq!(child.dependencies.len(), 2);
        assert_eq!(child.comment_count, 1);

        let child_state = store.get_computed(&child_key).unwrap();
        assert!(child_state.is_blocked);
        assert!(!child_state.is_ready);

        let epic = store.get_bead(&BeadKey::new("p1", "prb-epic")).unwrap();
        assert_eq!(epic.title, "Seed Epic Updated");
        assert_eq!(epic.epic_total_children, Some(1));
        assert_eq!(epic.epic_closed_children, Some(0));
        assert!(epic.comments_omitted);

        // Close blocker with a partial issue payload -> child transitions blocked -> ready
        // and is recorded in recently_unblocked with a fresh local arrival timestamp (within 1s).
        let close_blk: JournalEvent = serde_json::from_str(
            r#"{"seq":8,"ts":"2020-01-01T00:00:00Z","op":"close","issue_id":"prb-blk","actor":"andrii","issue":{"id":"prb-blk","title":"Blocker","status":"closed","priority":2,"issue_type":"task","updated_at":"2020-01-01T00:00:00Z","closed_at":"2020-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        assert!(store.apply_journal_event("p1", &close_blk));

        let child_after = store.get_computed(&child_key).unwrap();
        assert!(!child_after.is_blocked);
        assert!(child_after.is_ready);
        let unblocked_at = *store
            .recently_unblocked()
            .get(&child_key)
            .expect("child should be in recently_unblocked");
        assert!(
            Utc::now().signed_duration_since(unblocked_at) < Duration::seconds(5),
            "recently_unblocked must use local arrival time, got {unblocked_at}"
        );

        // dep_remove with BOTH scalar issue AND dep removes only that dep.
        let dep_rm: JournalEvent = serde_json::from_str(
            r#"{"seq":9,"ts":"2026-12-23T09:00:09Z","op":"dep_remove","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child Updated","status":"open","priority":0,"issue_type":"task","updated_at":"2026-12-23T09:00:09Z"},"dep":{"kind":"blocks","target":"prb-blk","metadata":"{}"}}"#,
        )
        .unwrap();
        assert!(store.apply_journal_event("p1", &dep_rm));
        let child_after_rm = store.get_bead(&child_key).unwrap();
        assert_eq!(child_after_rm.dependencies.len(), 1);
        assert_eq!(child_after_rm.dependencies[0].dep_type, "parent-child");
        assert_eq!(child_after_rm.parent.as_deref(), Some("prb-epic"));
        assert_eq!(child_after_rm.comment_count, 1);

        // Removing parent-child clears parent while keeping comment_count.
        let dep_rm_parent: JournalEvent = serde_json::from_str(
            r#"{"seq":10,"ts":"2026-12-23T09:00:10Z","op":"dep_remove","issue_id":"prb-child","actor":"andrii","issue":{"id":"prb-child","title":"Child Updated","status":"open","priority":0,"issue_type":"task","updated_at":"2026-12-23T09:00:10Z"},"dep":{"kind":"parent-child","target":"prb-epic","metadata":"{}"}}"#,
        )
        .unwrap();
        assert!(store.apply_journal_event("p1", &dep_rm_parent));
        let child_orphan = store.get_bead(&child_key).unwrap();
        assert!(child_orphan.dependencies.is_empty());
        assert_eq!(child_orphan.parent, None);
        assert_eq!(child_orphan.comment_count, 1);
    }

    #[test]
    fn epic_subtree_drilldown_reparents_open_grandchildren_under_closed_intermediate() {
        let mut epic = make_bead("ep-1", "Epic", "open", 1, "2026-01-01T10:00:00Z");
        epic.issue_type = Some("epic".into());

        let mut mid_closed = make_bead("mid-1", "Closed Mid", "closed", 1, "2026-01-01T10:05:00Z");
        mid_closed.parent = Some("ep-1".into());

        let mut open_grandchild =
            make_bead("gc-1", "Open Grandchild", "open", 0, "2026-01-01T10:10:00Z");
        open_grandchild.parent = Some("mid-1".into());

        let mut open_great_grandchild = make_bead(
            "ggc-1",
            "Open Great-Grandchild",
            "open",
            2,
            "2026-01-01T10:15:00Z",
        );
        open_great_grandchild.parent = Some("gc-1".into());

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("p1", "P1", ProjectColor::Emerald),
            vec![epic, mid_closed, open_grandchild, open_great_grandchild],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let cfg = AppConfig::default();
        let drill = QueryFilter {
            epic_subtree_root: Some(BeadKey::new("p1", "ep-1")),
            hide_closed: true,
            ..Default::default()
        };

        let mut expanded = HashSet::new();
        expanded.insert(BeadKey::new("p1", "gc-1"));
        let rows = store
            .index()
            .build_tree_rows(&drill, SortOrder::Priority, &expanded, &cfg);
        let layout: Vec<(&str, usize)> =
            rows.iter().map(|r| (r.key.id.as_str(), r.depth)).collect();
        assert_eq!(layout, vec![("ep-1", 0), ("gc-1", 1), ("ggc-1", 2)]);
    }

    #[test]
    fn format_relative_age_past_future_and_invalid() {
        let now = graph::parse_rfc3339("2026-06-15T12:00:00Z").unwrap();

        assert_eq!(format_relative_age("2026-06-15T11:59:30Z", now), "<1m ago");
        assert_eq!(format_relative_age("2026-06-15T11:46:00Z", now), "14m ago");
        assert_eq!(format_relative_age("2026-06-15T10:00:00Z", now), "2h ago");
        assert_eq!(format_relative_age("2026-06-12T12:00:00Z", now), "3d ago");
        assert_eq!(format_relative_age("2026-04-15T12:00:00Z", now), "2mo ago");
        assert_eq!(format_relative_age("2024-06-15T12:00:00Z", now), "2y ago");

        assert_eq!(format_relative_age("2026-06-15T12:00:25Z", now), "in <1m");
        assert_eq!(format_relative_age("2026-06-15T12:30:00Z", now), "in 30m");
        assert_eq!(format_relative_age("2026-06-15T17:00:00Z", now), "in 5h");
        assert_eq!(format_relative_age("2026-06-17T12:00:00Z", now), "in 2d");
        assert_eq!(format_relative_age("not-a-timestamp", now), "");
        assert_eq!(format_relative_age("", now), "");
    }

    #[test]
    fn early_live_health_before_initial_snapshot_is_preserved() {
        let mut store = UnifiedStore::new();
        let now = Utc::now();

        // Watcher reports Live before initial list_all snapshot lands.
        store.set_project_health("p-live", RepoHealth::Live);
        store.upsert_project_snapshot(
            make_project("p-live", "LiveRepo", ProjectColor::Indigo),
            vec![],
            vec![],
            vec![],
            now,
        );
        assert_eq!(
            store.project("p-live").map(|p| &p.health),
            Some(&RepoHealth::Live)
        );

        // Watcher reports Polling with reason before initial snapshot lands.
        let polling = RepoHealth::Polling {
            reason: Some("journal disabled".to_owned()),
        };
        store.set_project_health("p-poll", polling.clone());
        store.upsert_project_snapshot(
            make_project("p-poll", "PollRepo", ProjectColor::Emerald),
            vec![],
            vec![],
            vec![],
            now,
        );
        assert_eq!(store.project("p-poll").map(|p| &p.health), Some(&polling));
    }

    #[test]
    fn knowledge_cache_mutations_counts_staleness_and_preservation_across_bead_reload() {
        let mut store = UnifiedStore::new();
        let t0 = Utc::now();
        let cfg = make_project("p1", "Repo One", ProjectColor::Indigo);

        assert!(store.is_memories_stale("p1", t0, Duration::seconds(15)));

        store.upsert_project_snapshot(cfg.clone(), vec![], vec![], vec![], t0);
        assert!(store.is_memories_stale("p1", t0, Duration::seconds(15)));

        store.upsert_project_memories(
            "p1",
            KnowledgeSnapshot {
                memories: vec![
                    MemoryEntry {
                        key: "arch.dolt".into(),
                        value: "Use RepoActor".into(),
                    },
                    MemoryEntry {
                        key: "cli.env".into(),
                        value: "BD_JSON_ENVELOPE=1".into(),
                    },
                ],
                kv_entries: vec![KvEntry {
                    key: "schema_version".into(),
                    value: "1".into(),
                }],
            },
            Some(1024),
            t0,
        );

        assert_eq!(store.memory_count("p1"), 2);
        assert_eq!(store.total_memory_count(), 2);
        assert_eq!(store.kv_count("p1"), 1);
        assert_eq!(store.total_kv_count(), 1);
        assert_eq!(
            store.project_corpus_bytes("p1"),
            "arch.dolt".len()
                + "Use RepoActor".len()
                + "cli.env".len()
                + "BD_JSON_ENVELOPE=1".len()
        );
        assert!(!store.is_memories_stale("p1", t0 + Duration::seconds(15), Duration::seconds(15)));
        assert!(store.is_memories_stale("p1", t0 + Duration::seconds(16), Duration::seconds(15)));

        // Bead-only snapshot reload preserves memories, KV entries, budget, and synced_at.
        store.set_project_memories_error("p1", Some("transient error".into()));
        store.upsert_project_snapshot(
            cfg,
            vec![make_bead("b-1", "Task", "open", 2, "2026-01-01T10:00:00Z")],
            vec![],
            vec![],
            t0 + Duration::seconds(30),
        );
        let snap = store.project("p1").unwrap();
        assert_eq!(snap.memories.len(), 2);
        assert_eq!(snap.kv_entries.len(), 1);
        assert_eq!(snap.memory_budget_chars, Some(1024));
        assert_eq!(snap.memories_synced_at, Some(t0));
        assert_eq!(snap.memories_error.as_deref(), Some("transient error"));

        // Incremental upsert, lookup, and removal.
        let new_entry = MemoryEntry {
            key: "ui.focus".into(),
            value: "Keep Root FocusHandle".into(),
        };
        store.upsert_memory("p1", new_entry.clone());
        assert_eq!(
            store.get_memory(&MemoryKey::new("p1", "ui.focus")),
            Some(&new_entry)
        );
        assert_eq!(store.memory_count("p1"), 3);

        assert!(store.remove_memory("p1", "cli.env"));
        assert!(!store.remove_memory("p1", "does.not.exist"));
        assert_eq!(store.memory_count("p1"), 2);
        assert!(store.get_memory(&MemoryKey::new("p1", "cli.env")).is_none());

        // Successful memories upsert clears memories_error.
        store.upsert_project_memories("p1", KnowledgeSnapshot::default(), None, t0);
        assert_eq!(store.project("p1").unwrap().memories_error, None);
        assert_eq!(store.memory_count("p1"), 0);
        assert_eq!(store.kv_count("p1"), 0);
    }
}
