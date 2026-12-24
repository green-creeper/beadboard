//! Safe CLI adapter for `bd` 1.4.0.
//!
//! All commands are executed directly via [`std::process::Command`] (never through a shell),
//! with `BD_JSON_ENVELOPE=1`, validated IDs, and `--flag=value` argument encoding for all
//! user-supplied strings.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::beads::types::{
    BdError, Bead, BeadDetail, CreateBeadInput, KnowledgeSnapshot, KvEntry, MemoryEntry,
    RememberAction, RememberInput, RememberResult, StatusCategory, StatusDef, UpdateBeadInput,
    is_dolt_lock_message, is_memory_budget_message, is_schema_migration_message,
};

const DEP_ID_PREFIXES: &[&str] = &[
    "blocked-by:",
    "blocks:",
    "related-to:",
    "replies-to:",
    "parent-child:",
    "discovered-from:",
    "relates-to:",
];

/// Safe wrapper around the `bd` CLI binary.
#[derive(Clone, Debug)]
pub struct BdClient {
    bd_bin: PathBuf,
    actor: Option<String>,
}

impl Default for BdClient {
    fn default() -> Self {
        Self::new()
    }
}

impl BdClient {
    /// Construct a client invoking `bd` from `PATH`.
    pub fn new() -> Self {
        Self {
            bd_bin: PathBuf::from("bd"),
            actor: None,
        }
    }

    /// Construct a client targeting an explicit `bd` binary path.
    pub fn with_bin(bd_bin: impl Into<PathBuf>) -> Self {
        Self {
            bd_bin: bd_bin.into(),
            actor: None,
        }
    }

    /// Configure the `BEADS_ACTOR` value passed to mutating commands.
    pub fn with_actor(mut self, actor: impl Into<String>) -> Self {
        let actor = actor.into();
        let trimmed = actor.trim();
        self.actor = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
        self
    }

    /// Replace or clear the configured `BEADS_ACTOR`.
    pub fn set_actor(&mut self, actor: Option<String>) {
        self.actor = actor.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        });
    }

    /// Path to the configured `bd` binary.
    pub fn bd_bin(&self) -> &Path {
        &self.bd_bin
    }

    /// Configured `BEADS_ACTOR`, if any.
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }

    /// List all issues in `repo` (including closed issues).
    pub fn list_all(&self, repo: &Path, include_gates: bool) -> Result<Vec<Bead>, BdError> {
        let args = build_list_args(repo, include_gates);
        let value = self.run_json("list", &args, None)?;
        let mut beads: Vec<Bead> = match value {
            Value::Null => Vec::new(),
            other => serde_json::from_value(other)
                .map_err(|e| BdError::ParseError(format!("invalid list payload: {e}")))?,
        };
        for bead in &mut beads {
            bead.normalize_parent();
        }
        Ok(beads)
    }

    /// Fetch full issue details including comments and dependents.
    pub fn show_detail(&self, repo: &Path, id: &str) -> Result<BeadDetail, BdError> {
        let args = build_show_args(repo, id)?;
        let value = self.run_json("show", &args, None)?;
        BeadDetail::from_json_value(value)
    }

    /// Discover built-in and custom issue statuses with their categories.
    pub fn statuses(&self, repo: &Path) -> Result<Vec<StatusDef>, BdError> {
        let args = build_statuses_args(repo);
        let value = self.run_json("statuses", &args, None)?;
        parse_statuses_json(value)
    }

    /// Discover valid issue types (core + custom).
    pub fn types(&self, repo: &Path) -> Result<Vec<String>, BdError> {
        let args = build_types_args(repo);
        let value = self.run_json("types", &args, None)?;
        parse_types_json(value)
    }

    /// Create a new bead and return its assigned ID.
    pub fn create(&self, repo: &Path, input: &CreateBeadInput) -> Result<String, BdError> {
        let args = build_create_args(repo, input)?;
        let value = self.run_json("create", &args, None)?;
        extract_created_id(&value)
    }

    /// Update fields on an existing bead. No-op if `input` is empty.
    pub fn update(&self, repo: &Path, id: &str, input: &UpdateBeadInput) -> Result<(), BdError> {
        if input.is_empty() {
            validate_bead_id(id)?;
            return Ok(());
        }
        let args = build_update_args(repo, id, input)?;
        self.run_checked("update", &args, None)?;
        Ok(())
    }

    /// Close a bead with an optional close reason.
    pub fn close(&self, repo: &Path, id: &str, reason: Option<&str>) -> Result<(), BdError> {
        let args = build_close_args(repo, id, reason)?;
        self.run_checked("close", &args, None)?;
        Ok(())
    }

    /// Reopen a closed bead.
    pub fn reopen(&self, repo: &Path, id: &str) -> Result<(), BdError> {
        let args = build_reopen_args(repo, id)?;
        self.run_checked("reopen", &args, None)?;
        Ok(())
    }

    /// Add a comment to a bead using stdin so arbitrary text is never parsed as flags.
    pub fn add_comment(&self, repo: &Path, id: &str, body: &str) -> Result<(), BdError> {
        let args = build_comment_args(repo, id)?;
        self.run_checked("comment", &args, Some(body.as_bytes()))?;
        Ok(())
    }

    /// Add a dependency edge (`issue_id` depends on `depends_on_id`).
    pub fn add_dep(
        &self,
        repo: &Path,
        issue_id: &str,
        depends_on_id: &str,
        dep_type: Option<&str>,
    ) -> Result<(), BdError> {
        let args = build_add_dep_args(repo, issue_id, depends_on_id, dep_type)?;
        self.run_checked("dep add", &args, None)?;
        Ok(())
    }

    /// Remove a dependency edge between `issue_id` and `depends_on_id`.
    pub fn remove_dep(
        &self,
        repo: &Path,
        issue_id: &str,
        depends_on_id: &str,
    ) -> Result<(), BdError> {
        let args = build_remove_dep_args(repo, issue_id, depends_on_id)?;
        self.run_checked("dep remove", &args, None)?;
        Ok(())
    }

    /// Respond to a `human`-labeled bead.
    ///
    /// When `close` is `true`, calls `bd human respond` (which adds the comment and closes).
    /// When `close` is `false`, adds the response as a comment without closing the bead.
    pub fn human_respond(
        &self,
        repo: &Path,
        id: &str,
        response: &str,
        close: bool,
    ) -> Result<(), BdError> {
        if close {
            let args = build_human_respond_args(repo, id, response)?;
            self.run_checked("human respond", &args, None)?;
            Ok(())
        } else {
            self.add_comment(repo, id, response)
        }
    }

    /// Dismiss a `human`-labeled bead.
    ///
    /// When `close` is `true`, calls `bd human dismiss` (which closes with reason "Dismissed").
    /// When `close` is `false`, removes the `human` label without closing the bead.
    pub fn human_dismiss(&self, repo: &Path, id: &str, close: bool) -> Result<(), BdError> {
        if close {
            let args = build_human_dismiss_args(repo, id)?;
            self.run_checked("human dismiss", &args, None)?;
            Ok(())
        } else {
            let input = UpdateBeadInput::new().remove_label("human");
            self.update(repo, id, &input)
        }
    }

    /// Permanently delete a bead (`--force` is required by `bd delete`).
    pub fn delete(&self, repo: &Path, id: &str) -> Result<(), BdError> {
        let args = build_delete_args(repo, id)?;
        self.run_checked("delete", &args, None)?;
        Ok(())
    }

    /// Enable the durable events journal for `repo`.
    pub fn enable_events_journal(&self, repo: &Path) -> Result<(), BdError> {
        let args = build_enable_events_journal_args(repo);
        self.run_checked("config set", &args, None)?;
        Ok(())
    }

    /// Fetch both persistent memories (`memory.*` prefix stripped) and raw KV entries
    /// in a single `bd kv list --json` call.
    pub fn list_knowledge(&self, repo: &Path) -> Result<KnowledgeSnapshot, BdError> {
        let args = build_kv_list_args(repo);
        let value = self.run_json("kv list", &args, None)?;
        parse_knowledge_json(value)
    }

    /// List all persistent memories via `bd memories --json`, sorted by key.
    pub fn list_memories(&self, repo: &Path) -> Result<Vec<MemoryEntry>, BdError> {
        let args = build_memories_args(repo);
        let value = self.run_json("memories", &args, None)?;
        parse_memories_json(value)
    }

    /// Recall a single persistent memory by key. Returns `Ok(None)` when not found.
    pub fn recall(&self, repo: &Path, key: &str) -> Result<Option<MemoryEntry>, BdError> {
        let args = build_recall_args(repo, key)?;
        let output = self.exec("recall", &args, None)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if output.status.success() {
            let value = unwrap_envelope(&stdout)?;
            return parse_recall_json(value);
        }

        if let Ok(value) = unwrap_envelope(&stdout)
            && is_explicit_not_found(&value)
        {
            return Ok(None);
        }

        Err(extract_command_error(
            "recall",
            output.status.code(),
            &stdout,
            &stderr,
        ))
    }

    /// Write or update a persistent memory via `bd remember`.
    pub fn remember(&self, repo: &Path, input: &RememberInput) -> Result<RememberResult, BdError> {
        let args = build_remember_args(repo, input)?;
        let (value, stderr) = self.run_json_with_stderr("remember", &args, None)?;
        parse_remember_json(value, &stderr)
    }

    /// Delete a persistent memory by key. Returns `Ok(true)` if deleted, `Ok(false)` if missing.
    pub fn forget(&self, repo: &Path, key: &str) -> Result<bool, BdError> {
        let args = build_forget_args(repo, key)?;
        let output = self.exec("forget", &args, None)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if let Ok(value) = unwrap_envelope(&stdout)
            && let Some(deleted) = parse_forget_outcome(&value, output.status.success())
        {
            return Ok(deleted);
        }

        if output.status.success() {
            return Err(BdError::ParseError(format!(
                "unexpected forget response payload: {}",
                stdout.trim()
            )));
        }

        Err(extract_command_error(
            "forget",
            output.status.code(),
            &stdout,
            &stderr,
        ))
    }

    /// Read a configuration value via `bd config get`. Returns `Ok(None)` when unset or missing.
    pub fn config_get(&self, repo: &Path, key: &str) -> Result<Option<String>, BdError> {
        let args = build_config_get_args(repo, key)?;
        let output = self.exec("config get", &args, None)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if output.status.success() {
            let value = unwrap_envelope(&stdout)?;
            return parse_config_get_json(value);
        }

        let err = extract_command_error("config get", output.status.code(), &stdout, &stderr);
        if is_config_missing_error(&err) {
            return Ok(None);
        }
        Err(err)
    }

    fn run_json(
        &self,
        command_name: &str,
        args: &[OsString],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Value, BdError> {
        self.run_json_with_stderr(command_name, args, stdin_bytes)
            .map(|(value, _)| value)
    }

    fn run_json_with_stderr(
        &self,
        command_name: &str,
        args: &[OsString],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<(Value, String), BdError> {
        let output = self.exec(command_name, args, stdin_bytes)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if !output.status.success() {
            return Err(extract_command_error(
                command_name,
                output.status.code(),
                &stdout,
                &stderr,
            ));
        }

        let value = unwrap_envelope(&stdout)?;
        Ok((value, stderr.into_owned()))
    }

    fn run_checked(
        &self,
        command_name: &str,
        args: &[OsString],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Output, BdError> {
        let output = self.exec(command_name, args, stdin_bytes)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(extract_command_error(
                command_name,
                output.status.code(),
                &stdout,
                &stderr,
            ));
        }

        // Check for soft envelope failure even on exit code 0.
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !stdout.trim().is_empty()
            && let Err(err) = unwrap_envelope(&stdout)
            && !matches!(err, BdError::ParseError(_))
        {
            return Err(err);
        }

        Ok(output)
    }

    fn exec(
        &self,
        command_name: &str,
        args: &[OsString],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<Output, BdError> {
        let mut cmd = Command::new(&self.bd_bin);
        cmd.args(args)
            .env("BD_JSON_ENVELOPE", "1")
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(actor) = &self.actor {
            cmd.env("BEADS_ACTOR", actor);
        }

        if let Some(bytes) = stdin_bytes {
            cmd.stdin(Stdio::piped());
            let mut child = cmd
                .spawn()
                .map_err(|e| BdError::Io(format!("failed to spawn bd {command_name}: {e}")))?;

            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| BdError::Io(format!("missing stdin pipe for bd {command_name}")))?;

            // Write stdin concurrently with reading stdout/stderr so large comments cannot deadlock.
            std::thread::scope(|s| {
                s.spawn(move || {
                    let _ = stdin.write_all(bytes);
                });
                child.wait_with_output()
            })
            .map_err(|e| BdError::Io(format!("failed waiting on bd {command_name}: {e}")))
        } else {
            cmd.stdin(Stdio::null());
            cmd.output()
                .map_err(|e| BdError::Io(format!("failed to execute bd {command_name}: {e}")))
        }
    }
}

fn enrich_envelope_error(
    command_name: &str,
    exit_code: Option<i32>,
    err: BdError,
    stderr: &str,
) -> BdError {
    match err {
        BdError::CommandFailed { stderr: msg, .. } => {
            let combined = if msg.is_empty() {
                stderr.trim().to_owned()
            } else {
                msg
            };
            classify_command_error(command_name.to_owned(), exit_code, combined)
        }
        other => other,
    }
}

/// Extract a typed [`BdError`] from a failed command's stdout/stderr.
///
/// Handles both `{ "ok": false, "error": ... }` envelopes and `bd 1.4.0`'s
/// `{ "data": { "error": "...", "hint": "..." }, "schema_version": 1 }` stdout errors
/// emitted by `remember`, `forget`, `kv set`, and `kv clear`.
pub fn extract_command_error(
    command_name: &str,
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> BdError {
    match unwrap_envelope(stdout) {
        Err(BdError::ParseError(_)) => {}
        Err(err) => {
            return enrich_envelope_error(command_name, exit_code, err, stderr);
        }
        Ok(value) => {
            if let Some((message, hint)) = extract_data_error(&value) {
                let message = if message.is_empty() {
                    stderr.trim().to_owned()
                } else {
                    message
                };
                return classify_command_error_with_hint(
                    command_name.to_owned(),
                    exit_code,
                    message,
                    hint,
                );
            }
        }
    }

    let detail = if stderr.trim().is_empty() {
        stdout.trim().to_owned()
    } else {
        stderr.trim().to_owned()
    };
    classify_command_error(command_name.to_owned(), exit_code, detail)
}

fn extract_data_error(value: &Value) -> Option<(String, Option<String>)> {
    let Value::Object(map) = value else {
        return None;
    };
    let err_val = map.get("error")?;
    let (message, nested_hint) = match err_val {
        Value::String(s) => (s.trim().to_owned(), None),
        Value::Object(err_obj) => {
            let msg = err_obj
                .get("message")
                .or_else(|| err_obj.get("error"))
                .and_then(Value::as_str)
                .map(str::trim);
            let code = err_obj.get("code").and_then(Value::as_str).map(str::trim);
            let formatted = match (code, msg) {
                (Some(c), Some(m)) if !c.is_empty() && !m.is_empty() => format!("{c}: {m}"),
                (_, Some(m)) if !m.is_empty() => m.to_owned(),
                (Some(c), _) if !c.is_empty() => c.to_owned(),
                _ => Value::Object(err_obj.clone()).to_string(),
            };
            let nested = err_obj
                .get("hint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            (formatted, nested)
        }
        other => (other.to_string(), None),
    };
    let hint = map
        .get("hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(nested_hint);
    Some((message, hint))
}

/// Classify a failed `bd` command error message into a typed [`BdError`].
pub fn classify_command_error(command: String, exit_code: Option<i32>, stderr: String) -> BdError {
    classify_command_error_with_hint(command, exit_code, stderr, None)
}

/// Classify a failed `bd` command error message and optional hint into a typed [`BdError`].
pub fn classify_command_error_with_hint(
    command: String,
    exit_code: Option<i32>,
    stderr: String,
    hint: Option<String>,
) -> BdError {
    if is_dolt_lock_message(&stderr) {
        BdError::DoltLocked(stderr)
    } else if is_schema_migration_message(&stderr) {
        BdError::SchemaMigrationRequired(stderr)
    } else if command == "remember" && is_memory_budget_message(&stderr) {
        BdError::MemoryBudgetExceeded {
            message: stderr,
            hint,
        }
    } else {
        let stderr = match hint {
            Some(h) if !h.is_empty() && !stderr.contains(&h) => format!("{stderr} (hint: {h})"),
            _ => stderr,
        };
        BdError::CommandFailed {
            command,
            exit_code,
            stderr,
        }
    }
}

/// Validate a bead ID so it is non-empty and cannot be misinterpreted as a CLI flag.
pub fn validate_bead_id(id: &str) -> Result<&str, BdError> {
    if id.is_empty()
        || id.trim().is_empty()
        || id.starts_with('-')
        || id.chars().any(|c| c.is_whitespace() || c == '\0')
    {
        return Err(BdError::InvalidId(id.to_owned()));
    }
    Ok(id)
}

/// Validate a memory or KV key, allowing leading dashes and spaces while rejecting empty/NUL keys.
pub fn validate_kv_key(key: &str) -> Result<&str, BdError> {
    if key.is_empty() || key.contains('\0') {
        return Err(BdError::InvalidId(key.to_owned()));
    }
    Ok(key)
}

/// Strip known relation prefixes (`blocks:`, `blocked-by:`, etc.) from dependency IDs.
///
/// Cross-project `external:<project>:<capability>` references and bare IDs are returned unchanged.
pub fn normalize_dep_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in DEP_ID_PREFIXES {
        if lower.starts_with(prefix) {
            return trimmed[prefix.len()..].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

/// Unwrap a `bd` JSON response, supporting both `BD_JSON_ENVELOPE=1` envelopes and bare JSON.
///
/// Tolerates trailing advisory lines (e.g. `NOTE: ...`, `WARNING: ...`) emitted after the JSON value.
pub fn unwrap_envelope(raw: &str) -> Result<Value, BdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BdError::ParseError("empty output from bd".to_owned()));
    }

    let value = parse_json_allowing_trailing_notes(trimmed)?;

    let Value::Object(mut map) = value else {
        return Ok(value);
    };

    if let Some(ok_val) = map.get("ok").and_then(Value::as_bool) {
        if !ok_val {
            let err_msg = extract_envelope_error(&map);
            return Err(classify_command_error("json".to_owned(), None, err_msg));
        }

        if let Some(data) = map.remove("data") {
            return Ok(data);
        }

        let only_envelope_keys = map.keys().all(|k| {
            matches!(
                k.as_str(),
                "ok" | "meta" | "command" | "schema_version" | "warning" | "warnings"
            )
        });
        if only_envelope_keys {
            return Ok(Value::Null);
        }
        return Ok(Value::Object(map));
    }

    if map.contains_key("data") {
        let only_envelope_keys = map.keys().all(|k| {
            matches!(
                k.as_str(),
                "data" | "meta" | "command" | "schema_version" | "warning" | "warnings" | "count"
            )
        });
        if only_envelope_keys {
            return Ok(map.remove("data").unwrap_or(Value::Null));
        }
    }

    Ok(Value::Object(map))
}

fn parse_json_allowing_trailing_notes(trimmed: &str) -> Result<Value, BdError> {
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return Ok(val);
    }

    let mut stream = serde_json::Deserializer::from_str(trimmed).into_iter::<Value>();
    let Some(first) = stream.next() else {
        return Err(BdError::ParseError("no JSON value found".to_owned()));
    };
    let val = first.map_err(|e| BdError::ParseError(format!("invalid JSON: {e}")))?;
    let trailing = trimmed[stream.byte_offset()..].trim();
    if trailing.is_empty() || is_advisory_trailing_text(trailing) {
        Ok(val)
    } else {
        Err(BdError::ParseError(format!(
            "unexpected trailing output after JSON: {trailing}"
        )))
    }
}

fn is_advisory_trailing_text(trailing: &str) -> bool {
    trailing.lines().all(|line| {
        let l = line.trim();
        if l.is_empty() {
            return true;
        }
        let upper = l.to_ascii_uppercase();
        upper.starts_with("NOTE:")
            || upper.starts_with("WARN:")
            || upper.starts_with("WARNING:")
            || upper.starts_with("INFO:")
            || upper.starts_with("HINT:")
            || upper.starts_with("TIP:")
    })
}

fn extract_envelope_error(map: &serde_json::Map<String, Value>) -> String {
    match map.get("error") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(err_obj)) => {
            let msg = err_obj
                .get("message")
                .or_else(|| err_obj.get("error"))
                .and_then(Value::as_str);
            let code = err_obj.get("code").and_then(Value::as_str);
            match (code, msg) {
                (Some(c), Some(m)) => format!("{c}: {m}"),
                (None, Some(m)) => m.to_owned(),
                (Some(c), None) => c.to_owned(),
                (None, None) => Value::Object(err_obj.clone()).to_string(),
            }
        }
        Some(other) => other.to_string(),
        None => "bd returned ok=false without error details".to_owned(),
    }
}

/// Parse `bd statuses --json` payloads across built-in and custom status shapes.
pub fn parse_statuses_json(value: Value) -> Result<Vec<StatusDef>, BdError> {
    match value {
        Value::Array(items) => parse_status_array(items, None),
        Value::Object(mut map) => {
            if let Some(statuses) = map.remove("statuses") {
                return parse_statuses_json(statuses);
            }

            let mut out = Vec::new();
            for key in ["builtin", "built_in", "core", "built_in_statuses"] {
                if let Some(Value::Array(items)) = map.remove(key) {
                    out.extend(parse_status_array(items, Some(false))?);
                }
            }
            for key in ["custom", "custom_statuses"] {
                if let Some(Value::Array(items)) = map.remove(key) {
                    out.extend(parse_status_array(items, Some(true))?);
                }
            }

            if !out.is_empty() {
                Ok(out)
            } else {
                Err(BdError::ParseError(format!(
                    "unrecognized statuses payload: {}",
                    Value::Object(map)
                )))
            }
        }
        Value::Null => Ok(Vec::new()),
        other => Err(BdError::ParseError(format!(
            "expected statuses array or object, got {other}"
        ))),
    }
}

fn parse_status_array(
    items: Vec<Value>,
    default_is_custom: Option<bool>,
) -> Result<Vec<StatusDef>, BdError> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(name) => {
                let category = StatusCategory::default_for_name(&name);
                out.push(StatusDef {
                    name,
                    category,
                    is_custom: default_is_custom.unwrap_or(false),
                });
            }
            Value::Object(map) => {
                let name = map
                    .get("name")
                    .or_else(|| map.get("status"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BdError::ParseError("status object missing 'name' field".to_owned())
                    })?
                    .to_owned();

                let category = map
                    .get("category")
                    .and_then(Value::as_str)
                    .map(StatusCategory::from_str_lossy)
                    .unwrap_or_else(|| StatusCategory::default_for_name(&name));

                let is_custom = map
                    .get("is_custom")
                    .or_else(|| map.get("custom"))
                    .and_then(Value::as_bool)
                    .or(default_is_custom)
                    .unwrap_or(false);

                out.push(StatusDef {
                    name,
                    category,
                    is_custom,
                });
            }
            other => {
                return Err(BdError::ParseError(format!(
                    "expected status string or object, got {other}"
                )));
            }
        }
    }
    Ok(out)
}

/// Parse `bd types --json` payloads into a deduplicated ordered list of type names.
pub fn parse_types_json(value: Value) -> Result<Vec<String>, BdError> {
    let mut out = Vec::new();
    match value {
        Value::Array(items) => push_type_array(items, &mut out)?,
        Value::Object(mut map) => {
            if let Some(types) = map.remove("types") {
                return parse_types_json(types);
            }
            let mut matched = false;
            for key in [
                "core",
                "core_types",
                "builtin",
                "built_in",
                "system",
                "system_types",
                "custom",
                "custom_types",
            ] {
                if let Some(Value::Array(items)) = map.remove(key) {
                    matched = true;
                    push_type_array(items, &mut out)?;
                }
            }
            if !matched {
                return Err(BdError::ParseError(format!(
                    "unrecognized types payload: {}",
                    Value::Object(map)
                )));
            }
        }
        Value::Null => {}
        other => {
            return Err(BdError::ParseError(format!(
                "expected types array or object, got {other}"
            )));
        }
    }
    Ok(out)
}

fn push_type_array(items: Vec<Value>, out: &mut Vec<String>) -> Result<(), BdError> {
    for item in items {
        let name = match item {
            Value::String(s) => s,
            Value::Object(map) => map
                .get("name")
                .or_else(|| map.get("type"))
                .and_then(Value::as_str)
                .ok_or_else(|| BdError::ParseError("type object missing 'name' field".to_owned()))?
                .to_owned(),
            other => {
                return Err(BdError::ParseError(format!(
                    "expected type string or object, got {other}"
                )));
            }
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(())
}

fn extract_created_id(value: &Value) -> Result<String, BdError> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Ok(s.trim().to_owned()),
        Value::Object(map) => map
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| BdError::ParseError("create response missing 'id' field".to_owned())),
        Value::Array(items) if !items.is_empty() => extract_created_id(&items[0]),
        other => Err(BdError::ParseError(format!(
            "unexpected create response payload: {other}"
        ))),
    }
}

fn json_value_to_string(value: Value) -> String {
    match value {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn json_bool_like(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn is_explicit_not_found(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|map| map.get("found"))
        .and_then(json_bool_like)
        == Some(false)
}

fn is_config_missing_error(err: &BdError) -> bool {
    match err {
        BdError::CommandFailed { stderr, .. } => {
            let lower = stderr.to_ascii_lowercase();
            lower.contains("not found") || lower.contains("not set") || lower.contains("unset")
        }
        _ => false,
    }
}

/// Partition `bd kv list --json` output into sorted memories (`memory.*` stripped) and raw KV entries.
pub fn parse_knowledge_json(value: Value) -> Result<KnowledgeSnapshot, BdError> {
    let mut memories = Vec::new();
    let mut kv_entries = Vec::new();

    match value {
        Value::Null => {}
        Value::Object(map) => {
            for (key, val) in map {
                let value_str = json_value_to_string(val);
                if let Some(mem_key) = key.strip_prefix("memory.") {
                    memories.push(MemoryEntry {
                        key: mem_key.to_owned(),
                        value: value_str,
                    });
                } else {
                    kv_entries.push(KvEntry {
                        key,
                        value: value_str,
                    });
                }
            }
        }
        other => {
            return Err(BdError::ParseError(format!(
                "expected kv list object, got {other}"
            )));
        }
    }

    memories.sort_by(|a, b| a.key.cmp(&b.key));
    kv_entries.sort_by(|a, b| a.key.cmp(&b.key));

    Ok(KnowledgeSnapshot {
        memories,
        kv_entries,
    })
}

/// Parse `bd memories --json` output into a sorted list of [`MemoryEntry`] records.
pub fn parse_memories_json(value: Value) -> Result<Vec<MemoryEntry>, BdError> {
    let mut memories = Vec::new();
    match value {
        Value::Null => {}
        Value::Object(map) => {
            for (key, val) in map {
                memories.push(MemoryEntry {
                    key,
                    value: json_value_to_string(val),
                });
            }
        }
        other => {
            return Err(BdError::ParseError(format!(
                "expected memories object, got {other}"
            )));
        }
    }
    memories.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(memories)
}

/// Parse `bd recall --json` success payload into an optional [`MemoryEntry`].
pub fn parse_recall_json(value: Value) -> Result<Option<MemoryEntry>, BdError> {
    let Value::Object(mut map) = value else {
        return Err(BdError::ParseError(format!(
            "expected recall object, got {value}"
        )));
    };
    if map.get("found").and_then(json_bool_like) == Some(false) {
        return Ok(None);
    }
    let key = map
        .remove("key")
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .ok_or_else(|| BdError::ParseError("recall response missing 'key' field".to_owned()))?;
    let value = map
        .remove("value")
        .map(json_value_to_string)
        .unwrap_or_default();
    Ok(Some(MemoryEntry { key, value }))
}

/// Parse `bd remember --json` response and capture any non-empty trimmed stderr warning.
pub fn parse_remember_json(value: Value, stderr: &str) -> Result<RememberResult, BdError> {
    let Value::Object(mut map) = value else {
        return Err(BdError::ParseError(format!(
            "expected remember object, got {value}"
        )));
    };
    let action = match map.get("action").and_then(Value::as_str) {
        Some("updated") => RememberAction::Updated,
        Some("remembered") => RememberAction::Remembered,
        Some(other) => {
            return Err(BdError::ParseError(format!(
                "unknown remember action: {other:?}"
            )));
        }
        None => {
            return Err(BdError::ParseError(
                "remember response missing 'action' field".to_owned(),
            ));
        }
    };
    let key = map
        .remove("key")
        .and_then(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .ok_or_else(|| BdError::ParseError("remember response missing 'key' field".to_owned()))?;
    let value = map
        .remove("value")
        .map(json_value_to_string)
        .unwrap_or_default();
    let trimmed = stderr.trim();
    let warning = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    };
    Ok(RememberResult {
        action,
        entry: MemoryEntry { key, value },
        warning,
    })
}

/// Parse `bd forget --json` response across string (`"true"`/`"false"`) and boolean variants.
pub fn parse_forget_outcome(value: &Value, exit_success: bool) -> Option<bool> {
    let map = value.as_object()?;
    if let Some(deleted) = map.get("deleted").and_then(json_bool_like)
        && (deleted || exit_success)
    {
        return Some(deleted);
    }
    if let Some(found) = map.get("found").and_then(json_bool_like)
        && !found
    {
        return Some(false);
    }
    None
}

/// Parse `bd config get --json` payload, treating empty or null values as `None`.
pub fn parse_config_get_json(value: Value) -> Result<Option<String>, BdError> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) => {
            if s.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(s))
            }
        }
        Value::Object(mut map) => match map.remove("value") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => {
                if s.trim().is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(s))
                }
            }
            Some(other) => Ok(Some(other.to_string())),
        },
        other => Ok(Some(other.to_string())),
    }
}

fn push_repo_prefix(args: &mut Vec<OsString>, repo: &Path, readonly: bool) {
    args.push(OsString::from("-C"));
    args.push(repo.as_os_str().to_os_string());
    if readonly {
        args.push(OsString::from("--readonly"));
    }
}

fn push_flag(args: &mut Vec<OsString>, flag: &str, value: &str) {
    args.push(OsString::from(format!("{flag}={value}")));
}

pub fn build_list_args(repo: &Path, include_gates: bool) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("list"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--limit"));
    args.push(OsString::from("0"));
    args.push(OsString::from("--all"));
    if include_gates {
        args.push(OsString::from("--include-gates"));
    }
    args
}

pub fn build_show_args(repo: &Path, id: &str) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("show"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--include-comments"));
    args.push(OsString::from("--include-dependents"));
    push_flag(&mut args, "--id", id);
    Ok(args)
}

pub fn build_statuses_args(repo: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("statuses"));
    args.push(OsString::from("--json"));
    args
}

pub fn build_types_args(repo: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("types"));
    args.push(OsString::from("--json"));
    args
}

pub fn build_create_args(repo: &Path, input: &CreateBeadInput) -> Result<Vec<OsString>, BdError> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("create"));
    args.push(OsString::from("--json"));
    push_flag(&mut args, "--title", &input.title);

    if let Some(issue_type) = &input.issue_type {
        push_flag(&mut args, "--type", issue_type);
    }
    if let Some(priority) = input.priority {
        push_flag(&mut args, "--priority", &priority.to_string());
    }
    if let Some(description) = &input.description {
        push_flag(&mut args, "--description", description);
    }
    if let Some(design) = &input.design {
        push_flag(&mut args, "--design", design);
    }
    if let Some(acceptance) = &input.acceptance_criteria {
        push_flag(&mut args, "--acceptance", acceptance);
    }
    if let Some(notes) = &input.notes {
        push_flag(&mut args, "--notes", notes);
    }
    if let Some(assignee) = &input.assignee {
        push_flag(&mut args, "--assignee", assignee);
    }
    if let Some(status) = &input.status {
        push_flag(&mut args, "--status", status);
    }
    if let Some(parent) = &input.parent {
        let parent = validate_bead_id(parent)?;
        push_flag(&mut args, "--parent", parent);
    }
    if !input.labels.is_empty() {
        push_flag(&mut args, "--labels", &input.labels.join(","));
    }
    if !input.deps.is_empty() {
        for dep in &input.deps {
            if dep.trim().is_empty() || dep.starts_with('-') {
                return Err(BdError::InvalidId(dep.clone()));
            }
        }
        push_flag(&mut args, "--deps", &input.deps.join(","));
    }
    if let Some(due) = &input.due {
        push_flag(&mut args, "--due", due);
    }
    if let Some(defer_until) = &input.defer_until {
        push_flag(&mut args, "--defer", defer_until);
    }

    Ok(args)
}

pub fn build_update_args(
    repo: &Path,
    id: &str,
    input: &UpdateBeadInput,
) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("update"));
    args.push(OsString::from("--json"));

    if let Some(title) = &input.title {
        push_flag(&mut args, "--title", title);
    }
    if let Some(status) = &input.status {
        push_flag(&mut args, "--status", status);
    }
    if let Some(priority) = input.priority {
        push_flag(&mut args, "--priority", &priority.to_string());
    }
    if let Some(issue_type) = &input.issue_type {
        push_flag(&mut args, "--type", issue_type);
    }
    if let Some(description) = &input.description {
        push_flag(&mut args, "--description", description);
    }
    if let Some(design) = &input.design {
        push_flag(&mut args, "--design", design);
    }
    if let Some(acceptance) = &input.acceptance_criteria {
        push_flag(&mut args, "--acceptance", acceptance);
    }
    if let Some(notes) = &input.notes {
        if notes.is_empty() {
            args.push(OsString::from("--clear-notes"));
        } else {
            push_flag(&mut args, "--notes", notes);
        }
    }
    if let Some(append_notes) = &input.append_notes {
        push_flag(&mut args, "--append-notes", append_notes);
    }
    if let Some(assignee) = &input.assignee {
        push_flag(&mut args, "--assignee", assignee);
    }
    if let Some(parent) = &input.parent {
        if !parent.is_empty() {
            validate_bead_id(parent)?;
        }
        push_flag(&mut args, "--parent", parent);
    }
    for label in &input.add_labels {
        push_flag(&mut args, "--add-label", label);
    }
    for label in &input.remove_labels {
        push_flag(&mut args, "--remove-label", label);
    }
    if let Some(due) = &input.due {
        push_flag(&mut args, "--due", due);
    }
    if let Some(defer_until) = &input.defer_until {
        push_flag(&mut args, "--defer", defer_until);
    }
    if input.force {
        args.push(OsString::from("--force"));
    }

    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_close_args(
    repo: &Path,
    id: &str,
    reason: Option<&str>,
) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("close"));
    args.push(OsString::from("--json"));
    if let Some(reason) = reason {
        push_flag(&mut args, "--reason", reason);
    }
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_reopen_args(repo: &Path, id: &str) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("reopen"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_comment_args(repo: &Path, id: &str) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("comment"));
    args.push(OsString::from("--stdin"));
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_add_dep_args(
    repo: &Path,
    issue_id: &str,
    depends_on_id: &str,
    dep_type: Option<&str>,
) -> Result<Vec<OsString>, BdError> {
    let issue_id = validate_bead_id(issue_id)?;
    let normalized = normalize_dep_id(depends_on_id);
    validate_bead_id(&normalized)?;

    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("dep"));
    args.push(OsString::from("add"));
    args.push(OsString::from("--json"));
    if let Some(dep_type) = dep_type {
        push_flag(&mut args, "--type", dep_type);
    }
    args.push(OsString::from("--"));
    args.push(OsString::from(issue_id));
    args.push(OsString::from(normalized));
    Ok(args)
}

pub fn build_remove_dep_args(
    repo: &Path,
    issue_id: &str,
    depends_on_id: &str,
) -> Result<Vec<OsString>, BdError> {
    let issue_id = validate_bead_id(issue_id)?;
    let normalized = normalize_dep_id(depends_on_id);
    validate_bead_id(&normalized)?;

    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("dep"));
    args.push(OsString::from("remove"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(issue_id));
    args.push(OsString::from(normalized));
    Ok(args)
}

pub fn build_human_respond_args(
    repo: &Path,
    id: &str,
    response: &str,
) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("human"));
    args.push(OsString::from("respond"));
    args.push(OsString::from("--json"));
    push_flag(&mut args, "--response", response);
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_human_dismiss_args(repo: &Path, id: &str) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("human"));
    args.push(OsString::from("dismiss"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_delete_args(repo: &Path, id: &str) -> Result<Vec<OsString>, BdError> {
    let id = validate_bead_id(id)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("delete"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--force"));
    args.push(OsString::from("--"));
    args.push(OsString::from(id));
    Ok(args)
}

pub fn build_enable_events_journal_args(repo: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("config"));
    args.push(OsString::from("set"));
    args.push(OsString::from("events-journal"));
    args.push(OsString::from("true"));
    args
}

pub fn build_kv_list_args(repo: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("kv"));
    args.push(OsString::from("list"));
    args.push(OsString::from("--json"));
    args
}

pub fn build_memories_args(repo: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("memories"));
    args.push(OsString::from("--json"));
    args
}

pub fn build_recall_args(repo: &Path, key: &str) -> Result<Vec<OsString>, BdError> {
    let key = validate_kv_key(key)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("recall"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(key));
    Ok(args)
}

pub fn build_remember_args(repo: &Path, input: &RememberInput) -> Result<Vec<OsString>, BdError> {
    if input.content.trim().is_empty() {
        return Err(BdError::CommandFailed {
            command: "remember".to_owned(),
            exit_code: None,
            stderr: "memory content cannot be empty".to_owned(),
        });
    }
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("remember"));
    args.push(OsString::from("--json"));
    if let Some(key) = &input.key {
        let key = validate_kv_key(key)?;
        push_flag(&mut args, "--key", key);
    }
    if input.force {
        args.push(OsString::from("--force"));
    }
    args.push(OsString::from("--"));
    args.push(OsString::from(&input.content));
    Ok(args)
}

pub fn build_forget_args(repo: &Path, key: &str) -> Result<Vec<OsString>, BdError> {
    let key = validate_kv_key(key)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, false);
    args.push(OsString::from("forget"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(key));
    Ok(args)
}

pub fn build_config_get_args(repo: &Path, key: &str) -> Result<Vec<OsString>, BdError> {
    let key = validate_kv_key(key)?;
    let mut args = Vec::new();
    push_repo_prefix(&mut args, repo, true);
    args.push(OsString::from("config"));
    args.push(OsString::from("get"));
    args.push(OsString::from("--json"));
    args.push(OsString::from("--"));
    args.push(OsString::from(key));
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::{EventsTruncationError, JournalEvent};
    use serde_json::json;

    fn as_strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn unwrap_envelope_success() {
        let raw = r#"{"ok": true, "data": [{"id": "SLAM-1", "title": "Hello"}]}"#;
        let val = unwrap_envelope(raw).expect("should unwrap envelope");
        assert_eq!(val, json!([{"id": "SLAM-1", "title": "Hello"}]));
    }

    #[test]
    fn unwrap_envelope_data_only() {
        let raw = r#"{"data": {"id": "bb-1"}, "schema_version": 1}"#;
        let val = unwrap_envelope(raw).expect("should unwrap data-only envelope");
        assert_eq!(val, json!({"id": "bb-1"}));
    }

    #[test]
    fn unwrap_envelope_error_object_and_string() {
        let raw = r#"{"ok": false, "error": "issue not found"}"#;
        let err = unwrap_envelope(raw).unwrap_err();
        assert_eq!(
            err,
            BdError::CommandFailed {
                command: "json".to_owned(),
                exit_code: None,
                stderr: "issue not found".to_owned(),
            }
        );

        let raw_obj =
            r#"{"ok": false, "error": {"code": "locked", "message": "database is locked"}}"#;
        let err_obj = unwrap_envelope(raw_obj).unwrap_err();
        assert!(err_obj.is_transient_dolt_lock());
        assert!(matches!(err_obj, BdError::DoltLocked(_)));
    }

    #[test]
    fn unwrap_envelope_bare_array_and_object() {
        let arr = r#"[{"id": "a"}, {"id": "b"}]"#;
        assert_eq!(
            unwrap_envelope(arr).unwrap(),
            json!([{"id": "a"}, {"id": "b"}])
        );

        let obj = r#"{"id": "SLAM-42", "title": "Direct", "data": "kept"}"#;
        assert_eq!(
            unwrap_envelope(obj).unwrap(),
            json!({"id": "SLAM-42", "title": "Direct", "data": "kept"})
        );
    }

    #[test]
    fn unwrap_envelope_trailing_note_lines() {
        let raw = "{\"ok\": true, \"data\": [{\"id\": \"bb-1\"}]}\nNOTE: 2 ephemeral rows hidden\nWARNING: slow query\n";
        let val = unwrap_envelope(raw).expect("should ignore trailing NOTE lines");
        assert_eq!(val, json!([{"id": "bb-1"}]));

        let bad = "{\"ok\": true, \"data\": []}\ngarbage tail";
        assert!(matches!(unwrap_envelope(bad), Err(BdError::ParseError(_))));
    }

    #[test]
    fn validate_bead_id_rules() {
        assert_eq!(
            validate_bead_id("beadboard-9nf.1").unwrap(),
            "beadboard-9nf.1"
        );
        assert_eq!(validate_bead_id("SLAM-886.7").unwrap(), "SLAM-886.7");

        for invalid in [
            "", "   ", "-foo", "--all", "bd 1", "bd\t1", "bd\n1", "bd\0x",
        ] {
            assert!(
                matches!(validate_bead_id(invalid), Err(BdError::InvalidId(_))),
                "expected InvalidId for {invalid:?}"
            );
        }
    }

    #[test]
    fn normalize_dep_id_strips_known_prefixes() {
        assert_eq!(normalize_dep_id("blocked-by:bd-x1"), "bd-x1");
        assert_eq!(normalize_dep_id("blocks:SLAM-1"), "SLAM-1");
        assert_eq!(normalize_dep_id("related-to:bb-2"), "bb-2");
        assert_eq!(normalize_dep_id("replies-to:bb-3"), "bb-3");
        assert_eq!(normalize_dep_id("parent-child:epic-1"), "epic-1");
        assert_eq!(normalize_dep_id("discovered-from:bb-4"), "bb-4");
        assert_eq!(normalize_dep_id("relates-to:bb-5"), "bb-5");
        assert_eq!(normalize_dep_id("SLAM-886.7"), "SLAM-886.7");
        assert_eq!(
            normalize_dep_id("external:beads:mol-run-assignee"),
            "external:beads:mol-run-assignee"
        );
    }

    #[test]
    fn argv_builders_enforce_flag_safety() {
        let repo = Path::new("/tmp/repo");

        let list = as_strings(build_list_args(repo, true));
        assert_eq!(
            list,
            vec![
                "-C",
                "/tmp/repo",
                "--readonly",
                "list",
                "--json",
                "--limit",
                "0",
                "--all",
                "--include-gates",
            ]
        );

        let show = as_strings(build_show_args(repo, "SLAM-1").unwrap());
        assert_eq!(
            show,
            vec![
                "-C",
                "/tmp/repo",
                "--readonly",
                "show",
                "--json",
                "--include-comments",
                "--include-dependents",
                "--id=SLAM-1",
            ]
        );

        let create = as_strings(
            build_create_args(
                repo,
                &CreateBeadInput::new("-leading-dash")
                    .description("--not-a-flag")
                    .priority(1)
                    .issue_type("bug")
                    .labels(["ui", "p0"]),
            )
            .unwrap(),
        );
        assert!(create.contains(&"--title=-leading-dash".to_owned()));
        assert!(create.contains(&"--description=--not-a-flag".to_owned()));
        assert!(create.contains(&"--priority=1".to_owned()));
        assert!(create.contains(&"--type=bug".to_owned()));
        assert!(create.contains(&"--labels=ui,p0".to_owned()));

        let update = as_strings(
            build_update_args(
                repo,
                "SLAM-1",
                &UpdateBeadInput::new()
                    .title("-new-title")
                    .status("in_progress")
                    .notes("")
                    .add_label("needs-review"),
            )
            .unwrap(),
        );
        assert!(update.contains(&"--title=-new-title".to_owned()));
        assert!(update.contains(&"--status=in_progress".to_owned()));
        assert!(update.contains(&"--clear-notes".to_owned()));
        assert!(update.contains(&"--add-label=needs-review".to_owned()));
        assert_eq!(&update[update.len() - 2..], &["--", "SLAM-1"]);

        let respond =
            as_strings(build_human_respond_args(repo, "SLAM-1", "-yes, ship it").unwrap());
        assert!(respond.contains(&"--response=-yes, ship it".to_owned()));
        assert_eq!(&respond[respond.len() - 2..], &["--", "SLAM-1"]);

        let dep = as_strings(
            build_add_dep_args(repo, "bb-2", "blocked-by:bb-1", Some("blocks")).unwrap(),
        );
        assert!(dep.contains(&"--type=blocks".to_owned()));
        assert_eq!(&dep[dep.len() - 3..], &["--", "bb-2", "bb-1"]);

        let del = as_strings(build_delete_args(repo, "bb-9").unwrap());
        assert!(del.contains(&"--force".to_owned()));
        assert_eq!(&del[del.len() - 2..], &["--", "bb-9"]);

        assert!(build_show_args(repo, "--all").is_err());
        assert!(build_close_args(repo, "-bad", None).is_err());
    }

    #[test]
    fn parse_statuses_builtin_and_custom_categories() {
        let arr = json!([
            {"name": "open", "category": "active", "is_custom": false},
            {"name": "in_progress", "category": "wip", "custom": false},
            {"name": "closed", "category": "done"},
            {"name": "on_hold", "category": "frozen", "is_custom": true},
            {"name": "in_review", "category": "active", "is_custom": true}
        ]);
        let defs = parse_statuses_json(arr).unwrap();
        assert_eq!(defs.len(), 5);
        assert_eq!(
            defs[0],
            StatusDef {
                name: "open".into(),
                category: StatusCategory::Active,
                is_custom: false
            }
        );
        assert_eq!(defs[1].category, StatusCategory::Wip);
        assert_eq!(defs[2].category, StatusCategory::Done);
        assert_eq!(
            defs[3],
            StatusDef {
                name: "on_hold".into(),
                category: StatusCategory::Frozen,
                is_custom: true
            }
        );
        assert_eq!(
            defs[4],
            StatusDef {
                name: "in_review".into(),
                category: StatusCategory::Active,
                is_custom: true
            }
        );

        let split = json!({
            "builtin": [{"name": "open", "category": "active"}],
            "custom": [{"name": "qa_testing", "category": "wip"}]
        });
        let defs2 = parse_statuses_json(split).unwrap();
        assert!(!defs2[0].is_custom);
        assert!(defs2[1].is_custom);
        assert_eq!(defs2[1].category, StatusCategory::Wip);
    }

    #[test]
    fn parse_types_variants() {
        assert_eq!(
            parse_types_json(json!(["bug", "task", "bug"])).unwrap(),
            vec!["bug", "task"]
        );
        assert_eq!(
            parse_types_json(json!({"core": ["bug"], "custom": [{"name": "rfc"}]})).unwrap(),
            vec!["bug", "rfc"]
        );
    }

    #[test]
    fn dolt_lock_and_schema_error_classification() {
        for msg in [
            "Error: database is locked",
            "embeddeddolt: could not acquire lock on manifest",
            "flock failed: resource temporarily unavailable",
            "compaction in progress, retry the transaction",
            "waiting for lock on journal lock file",
        ] {
            let err = classify_command_error("list".into(), Some(1), msg.into());
            assert!(
                err.is_transient_dolt_lock(),
                "expected transient lock for {msg}"
            );
            assert!(matches!(err, BdError::DoltLocked(_)));
        }

        let cmd_lock = BdError::CommandFailed {
            command: "show".into(),
            exit_code: Some(1),
            stderr: "Error: database is locked".into(),
        };
        assert!(cmd_lock.is_transient_dolt_lock());

        let schema = classify_command_error(
            "list".into(),
            Some(1),
            "bd migrate required: schema skew".into(),
        );
        assert!(!schema.is_transient_dolt_lock());
        assert!(matches!(schema, BdError::SchemaMigrationRequired(_)));

        let normal = classify_command_error("show".into(), Some(1), "issue not found".into());
        assert!(!normal.is_transient_dolt_lock());
        assert!(matches!(normal, BdError::CommandFailed { .. }));
    }

    #[test]
    fn bead_parent_derivation_and_detail_deserialization() {
        let raw = json!({
            "id": "SLAM-886.7",
            "title": "Implement adapter",
            "status": "open",
            "priority": 1,
            "updated_at": "2026-12-23T09:00:00Z",
            "labels": null,
            "dependencies": [
                {"depends_on_id": "parent-child:SLAM-886", "type": "parent-child"},
                {"depends_on_id": "blocked-by:SLAM-886.1", "dependency_type": "blocks", "title": "Scaffold"}
            ],
            "dependents": [
                {"id": "SLAM-886.8", "type": "blocks", "status": "open"}
            ],
            "comments": [
                {"id": 42, "author": "andrii", "text": "Looks good", "created_at": "2026-12-23T09:05:00Z"}
            ]
        });

        let detail = BeadDetail::from_json_value(raw).unwrap();
        assert_eq!(detail.issue.parent.as_deref(), Some("SLAM-886"));
        assert_eq!(detail.dependencies[0].id, "SLAM-886");
        assert_eq!(detail.dependencies[1].id, "SLAM-886.1");
        assert_eq!(detail.dependencies[1].dep_type, "blocks");
        assert_eq!(detail.dependents[0].id, "SLAM-886.8");
        assert_eq!(detail.comments.len(), 1);
        assert_eq!(detail.comments[0].id.as_deref(), Some("42"));
        assert_eq!(detail.comments[0].body, "Looks good");
        assert!(detail.issue.labels.is_empty());
    }

    #[test]
    fn journal_event_and_truncation_error_deserialize() {
        let ev: JournalEvent = serde_json::from_str(
            r#"{"seq":12,"ts":"2026-12-23T09:00:00Z","op":"dep_add","issue_id":"bb-2","dep":{"kind":"blocks","target":"bb-1"}}"#,
        )
        .unwrap();
        assert_eq!(ev.seq, 12);
        assert_eq!(ev.op, "dep_add");
        assert_eq!(ev.dep.unwrap().target, "bb-1");

        let trunc: EventsTruncationError = serde_json::from_str(
            r#"{"code":"events_journal_truncated","since":5,"floor":100,"head":150}"#,
        )
        .unwrap();
        assert_eq!(trunc.code, "events_journal_truncated");
        assert_eq!(trunc.floor, 100);
        assert!(trunc.to_string().contains("events_journal_truncated"));
    }

    #[test]
    fn list_knowledge_partitions_sorts_and_preserves_nested_prefix() {
        let payload = json!({
            "schema_version": "custom-sv",
            "memory.zeta": "last",
            "alpha.raw": "first-kv",
            "memory.memory.nested": "nested-val",
            "memory.-dash-key": "dash-val",
            "memory.alpha": "first",
        });

        let snap = parse_knowledge_json(payload).unwrap();
        assert_eq!(
            snap.memories,
            vec![
                MemoryEntry {
                    key: "-dash-key".into(),
                    value: "dash-val".into(),
                },
                MemoryEntry {
                    key: "alpha".into(),
                    value: "first".into(),
                },
                MemoryEntry {
                    key: "memory.nested".into(),
                    value: "nested-val".into(),
                },
                MemoryEntry {
                    key: "zeta".into(),
                    value: "last".into(),
                },
            ]
        );
        assert_eq!(snap.memories[1].corpus_bytes(), 10);
        assert_eq!(
            snap.kv_entries,
            vec![
                KvEntry {
                    key: "alpha.raw".into(),
                    value: "first-kv".into(),
                },
                KvEntry {
                    key: "schema_version".into(),
                    value: "custom-sv".into(),
                },
            ]
        );
    }

    #[test]
    fn extract_command_error_handles_data_error_hint_and_budget_exceeded() {
        let budget_stdout = r#"{
            "data": {
                "error": "bd remember: memory corpus would be 336 chars, budget is 200 (168%) — refused; use --force to override",
                "hint": "raise memories.budget-chars, forget a memory, or pass --force"
            },
            "schema_version": 1
        }"#;
        let err = extract_command_error("remember", Some(1), budget_stdout, "");
        assert_eq!(
            err,
            BdError::MemoryBudgetExceeded {
                message: "bd remember: memory corpus would be 336 chars, budget is 200 (168%) — refused; use --force to override".into(),
                hint: Some("raise memories.budget-chars, forget a memory, or pass --force".into()),
            }
        );
        assert!(!err.is_transient_dolt_lock());
        assert!(err.to_string().contains("raise memories.budget-chars"));

        let single_word_stdout = r#"{
            "data": {
                "error": "no memory named \"solo\" to recall"
            },
            "schema_version": 1
        }"#;
        let err2 = extract_command_error("remember", Some(1), single_word_stdout, "");
        assert_eq!(
            err2,
            BdError::CommandFailed {
                command: "remember".into(),
                exit_code: Some(1),
                stderr: "no memory named \"solo\" to recall".into(),
            }
        );

        let generic_hint_stdout = r#"{
            "data": {
                "error": "invalid key",
                "hint": "pass --key"
            },
            "schema_version": 1
        }"#;
        let err3 = extract_command_error("kv set", Some(1), generic_hint_stdout, "");
        assert_eq!(
            err3,
            BdError::CommandFailed {
                command: "kv set".into(),
                exit_code: Some(1),
                stderr: "invalid key (hint: pass --key)".into(),
            }
        );

        let budget_keyword = extract_command_error(
            "remember",
            Some(1),
            r#"{"data":{"error":"exceeds memory budget"},"schema_version":1}"#,
            "",
        );
        assert!(matches!(
            budget_keyword,
            BdError::MemoryBudgetExceeded { hint: None, .. }
        ));

        // Non-budget errors containing the word "budget" must NOT be misclassified.
        let missing_config = extract_command_error(
            "config get",
            Some(1),
            r#"{"data":{"error":"config key memories.budget-chars not found"},"schema_version":1}"#,
            "",
        );
        assert!(matches!(missing_config, BdError::CommandFailed { .. }));

        let missing_config_memory_budget = extract_command_error(
            "config get",
            Some(1),
            r#"{"data":{"error":"memory budget key missing"},"schema_version":1}"#,
            "",
        );
        assert!(matches!(
            missing_config_memory_budget,
            BdError::CommandFailed { .. }
        ));

        let recall_budget = extract_command_error(
            "recall",
            Some(1),
            r#"{"data":{"error":"no memory named \"budget\" to recall"},"schema_version":1}"#,
            "",
        );
        assert!(matches!(recall_budget, BdError::CommandFailed { .. }));

        let remember_solo_budget = extract_command_error(
            "remember",
            Some(1),
            r#"{"data":{"error":"no memory named \"budget\" to recall"},"schema_version":1}"#,
            "",
        );
        assert!(matches!(
            remember_solo_budget,
            BdError::CommandFailed { .. }
        ));
    }

    #[test]
    fn forget_recall_remember_and_config_get_parsers() {
        assert_eq!(
            parse_forget_outcome(&json!({"deleted": "true", "key": "k"}), true),
            Some(true)
        );
        assert_eq!(
            parse_forget_outcome(&json!({"deleted": true, "key": "k"}), true),
            Some(true)
        );
        assert_eq!(
            parse_forget_outcome(&json!({"found": "false", "key": "k"}), false),
            Some(false)
        );
        assert_eq!(
            parse_forget_outcome(&json!({"found": false, "key": "k"}), false),
            Some(false)
        );
        assert_eq!(
            parse_forget_outcome(&json!({"error": "locked"}), false),
            None
        );

        assert_eq!(
            parse_recall_json(json!({"found": true, "key": "k", "value": "v"})).unwrap(),
            Some(MemoryEntry {
                key: "k".into(),
                value: "v".into(),
            })
        );
        assert_eq!(
            parse_recall_json(json!({"found": false, "key": "k", "value": ""})).unwrap(),
            None
        );

        let res = parse_remember_json(
            json!({"action": "updated", "key": "k", "value": "new val"}),
            "  warning line\n",
        )
        .unwrap();
        assert_eq!(res.action, RememberAction::Updated);
        assert_eq!(res.entry.key, "k");
        assert_eq!(res.warning.as_deref(), Some("warning line"));

        assert_eq!(
            parse_config_get_json(json!({"key": "memories.budget-chars", "value": ""})).unwrap(),
            None
        );
        assert_eq!(
            parse_config_get_json(json!({"key": "memories.budget-chars", "value": "500"})).unwrap(),
            Some("500".into())
        );
    }

    #[test]
    fn knowledge_argv_builders_enforce_positional_safety() {
        let repo = Path::new("/tmp/repo");

        assert_eq!(
            as_strings(build_kv_list_args(repo)),
            vec!["-C", "/tmp/repo", "--readonly", "kv", "list", "--json"]
        );
        assert_eq!(
            as_strings(build_memories_args(repo)),
            vec!["-C", "/tmp/repo", "--readonly", "memories", "--json"]
        );
        assert_eq!(
            as_strings(build_recall_args(repo, "-dash key").unwrap()),
            vec![
                "-C",
                "/tmp/repo",
                "--readonly",
                "recall",
                "--json",
                "--",
                "-dash key",
            ]
        );
        assert_eq!(
            as_strings(
                build_remember_args(
                    repo,
                    &RememberInput {
                        key: Some("--dash key".into()),
                        content: "--leading-dash content".into(),
                        force: true,
                    },
                )
                .unwrap()
            ),
            vec![
                "-C",
                "/tmp/repo",
                "remember",
                "--json",
                "--key=--dash key",
                "--force",
                "--",
                "--leading-dash content",
            ]
        );
        assert_eq!(
            as_strings(build_forget_args(repo, "--forget me").unwrap()),
            vec!["-C", "/tmp/repo", "forget", "--json", "--", "--forget me",]
        );
        assert_eq!(
            as_strings(build_config_get_args(repo, "memories.budget-chars").unwrap()),
            vec![
                "-C",
                "/tmp/repo",
                "--readonly",
                "config",
                "get",
                "--json",
                "--",
                "memories.budget-chars",
            ]
        );

        assert!(matches!(
            build_forget_args(repo, ""),
            Err(BdError::InvalidId(_))
        ));
        assert!(matches!(
            build_forget_args(repo, "bad\0key"),
            Err(BdError::InvalidId(_))
        ));
        assert!(matches!(
            build_remember_args(
                repo,
                &RememberInput {
                    key: Some("".into()),
                    content: "valid content".into(),
                    force: false,
                }
            ),
            Err(BdError::InvalidId(_))
        ));
        assert!(matches!(
            build_remember_args(
                repo,
                &RememberInput {
                    key: None,
                    content: "   \n\t ".into(),
                    force: false,
                }
            ),
            Err(BdError::CommandFailed { .. })
        ));
    }
}
