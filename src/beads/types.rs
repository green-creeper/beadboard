//! Domain models for Beads (`bd` 1.4.0) CLI responses, mutations, and errors.

use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Cross-project stable identity for a bead.
#[derive(Hash, Eq, PartialEq, Ord, PartialOrd, Clone, Debug, Serialize, Deserialize)]
pub struct BeadKey {
    pub project_id: String,
    pub id: String,
}

impl BeadKey {
    pub fn new(project_id: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            id: id.into(),
        }
    }
}

impl fmt::Display for BeadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.project_id, self.id)
    }
}

/// Cross-project stable identity for a persistent memory entry.
#[derive(Hash, Eq, PartialEq, Ord, PartialOrd, Clone, Debug, Serialize, Deserialize)]
pub struct MemoryKey {
    pub project_id: String,
    pub key: String,
}

impl MemoryKey {
    pub fn new(project_id: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            key: key.into(),
        }
    }
}

impl fmt::Display for MemoryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.project_id, self.key)
    }
}

/// Persistent memory entry stored under the reserved `memory.` prefix in Beads KV.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub key: String,
    pub value: String,
}

impl MemoryEntry {
    /// Combined byte length of `key` and `value` matching `bd` memory budget accounting.
    pub fn corpus_bytes(&self) -> usize {
        self.key.len() + self.value.len()
    }
}

/// Non-memory key/value entry from the Beads KV store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvEntry {
    pub key: String,
    pub value: String,
}

/// Combined snapshot of persistent memories and raw KV entries, both sorted by `key`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeSnapshot {
    pub memories: Vec<MemoryEntry>,
    pub kv_entries: Vec<KvEntry>,
}

/// Input payload for writing or updating a persistent memory via `bd remember`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RememberInput {
    pub key: Option<String>,
    pub content: String,
    pub force: bool,
}

/// Action reported by `bd remember`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RememberAction {
    Remembered,
    Updated,
}

/// Outcome of a successful `bd remember` call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RememberResult {
    pub action: RememberAction,
    pub entry: MemoryEntry,
    #[serde(default)]
    pub warning: Option<String>,
}

/// Deserialize JSON `null` as `T::default()` (Go nil slices serialize as `null`).
fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// Deserialize an optional ID that may arrive as either a JSON string or integer.
fn deserialize_opt_string_or_int<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StringOrIntVisitor;

    impl<'de> Visitor<'de> for StringOrIntVisitor {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a string, integer, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Self::Value, D2::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_owned()))
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
    }

    deserializer.deserialize_any(StringOrIntVisitor)
}

/// Deserialize an optional `i64` that may arrive as either a JSON integer, numeric string, or null.
///
/// `bd` 1.4.0 emits `revision` as a quoted 64-bit integer string (e.g. `"4847566566391328767"`).
fn deserialize_opt_i64_or_string<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct I64OrStringVisitor;

    impl<'de> Visitor<'de> for I64OrStringVisitor {
        type Value = Option<i64>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an integer, numeric string, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Self::Value, D2::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            i64::try_from(v).map(Some).map_err(de::Error::custom)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed.parse::<i64>().map(Some).map_err(de::Error::custom)
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            self.visit_str(&v)
        }
    }

    deserializer.deserialize_any(I64OrStringVisitor)
}

/// Raw dependency record as emitted inside `bd list --json` and `bd show --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawDep {
    #[serde(default)]
    pub issue_id: Option<String>,
    #[serde(default, alias = "id")]
    pub depends_on_id: String,
    #[serde(default, alias = "type", alias = "dependency_type")]
    pub dep_type: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
}

/// Normalized dependency summary for the detail inspector and graph views.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeadDepSummary {
    pub id: String,
    pub dep_type: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
}

/// Core bead record returned by `bd list --json --limit 0 --all`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bead {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub priority: u8,
    #[serde(default, alias = "type")]
    pub issue_type: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub labels: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub design: Option<String>,
    #[serde(default, alias = "acceptance")]
    pub acceptance_criteria: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub updated_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub defer_until: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub dependencies: Vec<RawDep>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub dependents: Vec<RawDep>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub comment_count: usize,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub comments_omitted: bool,
    #[serde(default)]
    pub epic_total_children: Option<usize>,
    #[serde(default)]
    pub epic_closed_children: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_opt_i64_or_string")]
    pub revision: Option<i64>,
}

impl Bead {
    /// Populate `self.parent` from a `parent-child` dependency if `parent` is absent.
    ///
    /// Known dependency prefixes (e.g. `parent-child:`) are stripped from the resolved ID.
    pub fn normalize_parent(&mut self) {
        if self.parent.as_deref().is_some_and(|p| !p.is_empty()) {
            if let Some(p) = self.parent.take() {
                self.parent = Some(crate::beads::client::normalize_dep_id(&p));
            }
            return;
        }

        if let Some(dep) = self
            .dependencies
            .iter()
            .find(|d| d.dep_type == "parent-child" && !d.depends_on_id.is_empty())
        {
            let target = crate::beads::client::normalize_dep_id(&dep.depends_on_id);
            if !target.is_empty() && target != self.id {
                self.parent = Some(target);
            }
        }
    }

    /// Returns the explicit or dependency-derived parent bead ID.
    pub fn effective_parent(&self) -> Option<&str> {
        if let Some(parent) = self.parent.as_deref()
            && !parent.is_empty()
        {
            return Some(parent);
        }

        self.dependencies
            .iter()
            .find(|d| d.dep_type == "parent-child" && !d.depends_on_id.is_empty())
            .map(|d| d.depends_on_id.as_str())
    }
}

/// Comment attached to a bead in `bd show --json --include-comments` or journal events.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeadComment {
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub id: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default, alias = "text", alias = "content")]
    pub body: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

/// Full issue detail returned by `bd show --json --include-comments --include-dependents --id=<id>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BeadDetail {
    pub issue: Bead,
    pub comments: Vec<BeadComment>,
    pub dependencies: Vec<BeadDepSummary>,
    pub dependents: Vec<BeadDepSummary>,
}

impl BeadDetail {
    /// Convert a raw `bd show --json` object into a normalized `BeadDetail`.
    pub fn from_json_value(value: serde_json::Value) -> Result<Self, BdError> {
        let mut obj = match value {
            serde_json::Value::Object(map) => map,
            serde_json::Value::Array(mut arr) if !arr.is_empty() => match arr.remove(0) {
                serde_json::Value::Object(map) => map,
                other => {
                    return Err(BdError::ParseError(format!(
                        "expected bead object in array, got {other}"
                    )));
                }
            },
            other => {
                return Err(BdError::ParseError(format!(
                    "expected bead detail object, got {other}"
                )));
            }
        };

        let comments: Vec<BeadComment> = match obj.remove("comments") {
            Some(serde_json::Value::Null) | None => Vec::new(),
            Some(val) => serde_json::from_value(val)
                .map_err(|e| BdError::ParseError(format!("invalid comments field: {e}")))?,
        };

        let mut issue: Bead = serde_json::from_value(serde_json::Value::Object(obj))
            .map_err(|e| BdError::ParseError(format!("invalid bead detail payload: {e}")))?;
        issue.normalize_parent();

        let dependencies = issue
            .dependencies
            .iter()
            .map(dep_summary_from_raw)
            .collect();
        let dependents = issue.dependents.iter().map(dep_summary_from_raw).collect();

        Ok(Self {
            issue,
            comments,
            dependencies,
            dependents,
        })
    }
}

fn dep_summary_from_raw(raw: &RawDep) -> BeadDepSummary {
    let raw_id = if !raw.depends_on_id.is_empty() {
        raw.depends_on_id.as_str()
    } else {
        raw.issue_id.as_deref().unwrap_or_default()
    };

    BeadDepSummary {
        id: crate::beads::client::normalize_dep_id(raw_id),
        dep_type: raw.dep_type.clone(),
        title: raw.title.clone(),
        status: raw.status.clone(),
        priority: raw.priority,
    }
}

impl<'de> Deserialize<'de> for BeadDetail {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct BeadDetailVisitor;

        impl<'de> Visitor<'de> for BeadDetailVisitor {
            type Value = BeadDetail;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bead detail JSON object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut obj = serde_json::Map::new();
                while let Some((k, v)) = map.next_entry::<String, serde_json::Value>()? {
                    obj.insert(k, v);
                }
                BeadDetail::from_json_value(serde_json::Value::Object(obj))
                    .map_err(de::Error::custom)
            }
        }

        deserializer.deserialize_map(BeadDetailVisitor)
    }
}

/// Semantic category assigned by `bd statuses --json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusCategory {
    #[default]
    Active,
    Wip,
    Done,
    Frozen,
}

impl StatusCategory {
    /// Parse a category string tolerantly, falling back to `Active`.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" | "open" | "ready" => Self::Active,
            "wip" | "in_progress" | "in-progress" | "blocked" | "hooked" => Self::Wip,
            "done" | "closed" | "completed" | "tombstone" => Self::Done,
            "frozen" | "deferred" | "backlog" | "pinned" | "parked" => Self::Frozen,
            _ => Self::Active,
        }
    }

    /// Infer a reasonable default category from a built-in status name when omitted.
    pub fn default_for_name(name: &str) -> Self {
        Self::from_str_lossy(name)
    }
}

/// Status definition returned by `bd statuses --json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusDef {
    pub name: String,
    #[serde(default)]
    pub category: StatusCategory,
    #[serde(default, alias = "custom")]
    pub is_custom: bool,
}

/// Dependency payload inside a `JournalEvent`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalDep {
    #[serde(default, alias = "type", alias = "dep_type", alias = "dependency_type")]
    pub kind: String,
    #[serde(default, alias = "depends_on_id")]
    pub target: String,
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
}

/// Single JSONL record emitted by `bd events tail --follow --json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEvent {
    pub seq: u64,
    #[serde(default)]
    pub ts: String,
    pub op: String,
    #[serde(default)]
    pub issue_id: String,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub issue: Option<Bead>,
    #[serde(default)]
    pub dep: Option<JournalDep>,
    #[serde(default)]
    pub comment: Option<BeadComment>,
}

/// Structured error emitted when `bd events tail --since=N` falls behind retention.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsTruncationError {
    pub code: String,
    #[serde(default)]
    pub error: Option<String>,
    pub floor: u64,
    pub head: u64,
    pub since: u64,
}

impl fmt::Display for EventsTruncationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.error {
            Some(msg) if !msg.is_empty() => write!(
                f,
                "{}: {msg} (since={}, floor={}, head={})",
                self.code, self.since, self.floor, self.head
            ),
            _ => write!(
                f,
                "{}: journal truncated (since={}, floor={}, head={})",
                self.code, self.since, self.floor, self.head
            ),
        }
    }
}

impl std::error::Error for EventsTruncationError {}

/// Builder for creating a new bead via `bd create`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateBeadInput {
    pub title: String,
    pub issue_type: Option<String>,
    pub priority: Option<u8>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance_criteria: Option<String>,
    pub notes: Option<String>,
    pub assignee: Option<String>,
    pub status: Option<String>,
    pub parent: Option<String>,
    pub labels: Vec<String>,
    pub deps: Vec<String>,
    pub due: Option<String>,
    pub defer_until: Option<String>,
}

impl CreateBeadInput {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Default::default()
        }
    }

    pub fn issue_type(mut self, issue_type: impl Into<String>) -> Self {
        self.issue_type = Some(issue_type.into());
        self
    }

    pub fn priority(mut self, priority: u8) -> Self {
        self.priority = Some(priority);
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn design(mut self, design: impl Into<String>) -> Self {
        self.design = Some(design.into());
        self
    }

    pub fn acceptance_criteria(mut self, acceptance_criteria: impl Into<String>) -> Self {
        self.acceptance_criteria = Some(acceptance_criteria.into());
        self
    }

    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    pub fn assignee(mut self, assignee: impl Into<String>) -> Self {
        self.assignee = Some(assignee.into());
        self
    }

    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn labels<I, S>(mut self, labels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.labels = labels.into_iter().map(Into::into).collect();
        self
    }

    pub fn deps<I, S>(mut self, deps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.deps = deps.into_iter().map(Into::into).collect();
        self
    }

    pub fn due(mut self, due: impl Into<String>) -> Self {
        self.due = Some(due.into());
        self
    }

    pub fn defer_until(mut self, defer_until: impl Into<String>) -> Self {
        self.defer_until = Some(defer_until.into());
        self
    }
}

/// Builder for updating an existing bead via `bd update`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateBeadInput {
    pub title: Option<String>,
    pub status: Option<String>,
    pub priority: Option<u8>,
    pub issue_type: Option<String>,
    pub description: Option<String>,
    pub design: Option<String>,
    pub acceptance_criteria: Option<String>,
    pub notes: Option<String>,
    pub append_notes: Option<String>,
    pub assignee: Option<String>,
    pub parent: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub due: Option<String>,
    pub defer_until: Option<String>,
    pub force: bool,
}

impl UpdateBeadInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    pub fn priority(mut self, priority: u8) -> Self {
        self.priority = Some(priority);
        self
    }

    pub fn issue_type(mut self, issue_type: impl Into<String>) -> Self {
        self.issue_type = Some(issue_type.into());
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn design(mut self, design: impl Into<String>) -> Self {
        self.design = Some(design.into());
        self
    }

    pub fn acceptance_criteria(mut self, acceptance_criteria: impl Into<String>) -> Self {
        self.acceptance_criteria = Some(acceptance_criteria.into());
        self
    }

    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    pub fn append_notes(mut self, notes: impl Into<String>) -> Self {
        self.append_notes = Some(notes.into());
        self
    }

    pub fn assignee(mut self, assignee: impl Into<String>) -> Self {
        self.assignee = Some(assignee.into());
        self
    }

    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn add_label(mut self, label: impl Into<String>) -> Self {
        self.add_labels.push(label.into());
        self
    }

    pub fn remove_label(mut self, label: impl Into<String>) -> Self {
        self.remove_labels.push(label.into());
        self
    }

    pub fn due(mut self, due: impl Into<String>) -> Self {
        self.due = Some(due.into());
        self
    }

    pub fn defer_until(mut self, defer_until: impl Into<String>) -> Self {
        self.defer_until = Some(defer_until.into());
        self
    }

    pub fn force(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    /// Returns `true` when no fields are set to mutate.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.status.is_none()
            && self.priority.is_none()
            && self.issue_type.is_none()
            && self.description.is_none()
            && self.design.is_none()
            && self.acceptance_criteria.is_none()
            && self.notes.is_none()
            && self.append_notes.is_none()
            && self.assignee.is_none()
            && self.parent.is_none()
            && self.add_labels.is_empty()
            && self.remove_labels.is_empty()
            && self.due.is_none()
            && self.defer_until.is_none()
    }
}

/// Errors produced by `BdClient` and payload parsers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BdError {
    CommandFailed {
        command: String,
        exit_code: Option<i32>,
        stderr: String,
    },
    InvalidId(String),
    DoltLocked(String),
    SchemaMigrationRequired(String),
    MemoryBudgetExceeded {
        message: String,
        hint: Option<String>,
    },
    ParseError(String),
    Io(String),
}

impl BdError {
    /// Returns `true` when this error reflects a transient embedded-Dolt lock or compaction.
    pub fn is_transient_dolt_lock(&self) -> bool {
        match self {
            Self::DoltLocked(_) => true,
            Self::CommandFailed { stderr, .. } => is_dolt_lock_message(stderr),
            _ => false,
        }
    }
}

pub(crate) fn is_dolt_lock_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "database is locked",
        "dolt lock",
        "could not acquire lock",
        "unable to acquire lock",
        "failed to acquire lock",
        "lock file",
        "flock",
        "noms lock",
        "manifest lock",
        "journal lock",
        "waiting for lock",
        "compaction in progress",
        "embeddeddolt: lock",
        "resource temporarily unavailable",
        "sql_busy",
        "database is busy",
        "retry the transaction",
    ];
    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

pub(crate) fn is_schema_migration_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "schema migration required",
        "migration required",
        "schema version mismatch",
        "schema skew",
        "bd migrate",
        "incompatible schema",
        "database schema is out of date",
        "needs migration",
    ];
    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

pub(crate) fn is_memory_budget_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("use --force to override")
        || lower.contains("memory budget")
        || lower.contains("budget is ")
        || lower.contains("exceeds memory budget")
        || (lower.contains("corpus would be") && lower.contains("budget"))
}

impl fmt::Display for BdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CommandFailed {
                command,
                exit_code,
                stderr,
            } => match exit_code {
                Some(code) => write!(f, "bd {command} failed (exit {code}): {stderr}"),
                None => write!(f, "bd {command} failed: {stderr}"),
            },
            Self::InvalidId(id) => write!(f, "invalid bead ID: {id:?}"),
            Self::DoltLocked(msg) => write!(f, "embedded Dolt database is locked: {msg}"),
            Self::SchemaMigrationRequired(msg) => {
                write!(f, "beads schema migration required: {msg}")
            }
            Self::MemoryBudgetExceeded { message, hint } => match hint {
                Some(h) if !h.is_empty() => {
                    write!(f, "memory budget exceeded: {message} (hint: {h})")
                }
                _ => write!(f, "memory budget exceeded: {message}"),
            },
            Self::ParseError(msg) => write!(f, "failed to parse bd JSON output: {msg}"),
            Self::Io(msg) => write!(f, "I/O error invoking bd: {msg}"),
        }
    }
}

impl std::error::Error for BdError {}
