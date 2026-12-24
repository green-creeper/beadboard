//! Pure, unit-testable query, grouping, budget, slug, and formatting helpers for Knowledge & Memories.

use crate::beads::types::{KvEntry, MemoryEntry, MemoryKey};
use crate::config::ProjectColor;
use crate::store::{ProjectScope, UnifiedStore};

const MAX_AUTO_SLUG_CHARS: usize = 50;

/// Flattened persistent memory entry enriched with owning project metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRow {
    pub key: MemoryKey,
    pub project_name: String,
    pub project_color: ProjectColor,
    pub entry: MemoryEntry,
}

/// Flattened raw KV store entry enriched with owning project metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KvRow {
    pub project_id: String,
    pub project_name: String,
    pub project_color: ProjectColor,
    pub entry: KvEntry,
}

/// Per-project group of filtered memories for the View 6 Grouped list mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectMemoryGroup {
    pub project_id: String,
    pub project_name: String,
    pub project_color: ProjectColor,
    pub pinned: bool,
    pub budget_chars: Option<usize>,
    pub corpus_bytes: usize,
    pub items: Vec<MemoryRow>,
}

/// Severity threshold for a repository's memory corpus budget (`memories.budget-chars`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetLevel {
    Ok,
    Warning,
    Exceeded,
}

/// Computed usage summary against an optional `memories.budget-chars` ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetStatus {
    pub used_bytes: usize,
    pub limit_bytes: usize,
    pub percent: usize,
    pub level: BudgetLevel,
}

/// Compute budget utilization and warning/exceeded severity when a positive limit is configured.
///
/// - `Ok`: `< 80%`
/// - `Warning`: `>= 80%` and `< 100%`
/// - `Exceeded`: `>= 100%`
pub fn compute_budget_status(
    used_bytes: usize,
    limit_bytes: Option<usize>,
) -> Option<BudgetStatus> {
    let limit = limit_bytes.filter(|&n| n > 0)?;
    let used_u128 = used_bytes as u128;
    let limit_u128 = limit as u128;
    let percent = ((used_u128.saturating_mul(100)) / limit_u128) as usize;
    let level = if used_bytes >= limit {
        BudgetLevel::Exceeded
    } else if used_u128.saturating_mul(100) >= limit_u128.saturating_mul(80) {
        BudgetLevel::Warning
    } else {
        BudgetLevel::Ok
    };
    Some(BudgetStatus {
        used_bytes,
        limit_bytes: limit,
        percent,
        level,
    })
}

/// Project the updated corpus byte total after creating or overwriting a memory entry.
pub fn projected_corpus_bytes(
    current_total: usize,
    existing_entry: Option<&MemoryEntry>,
    new_key: &str,
    new_value: &str,
) -> usize {
    let old_bytes = existing_entry.map(MemoryEntry::corpus_bytes).unwrap_or(0);
    let new_bytes = new_key.len().saturating_add(new_value.len());
    current_total
        .saturating_sub(old_bytes)
        .saturating_add(new_bytes)
}

/// Preview the kebab-case key `bd remember` auto-generates for multi-word content.
///
/// Returns `None` for empty or single-word content (which `bd remember` rejects without `--key`).
pub fn preview_auto_slug(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.split_whitespace().count() < 2 {
        return None;
    }

    let mut slug = String::new();
    let mut last_was_dash = false;

    for ch in trimmed.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                slug.push(lower);
            }
            last_was_dash = false;
        } else if !slug.is_empty() && !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }
    }

    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return None;
    }

    if slug.chars().count() <= MAX_AUTO_SLUG_CHARS {
        return Some(slug.to_owned());
    }

    let mut truncated = String::with_capacity(MAX_AUTO_SLUG_CHARS);
    for (idx, ch) in slug.chars().enumerate() {
        if idx >= MAX_AUTO_SLUG_CHARS {
            break;
        }
        truncated.push(ch);
    }

    let bounded = if let Some(cut) = truncated.rfind('-')
        && cut >= MAX_AUTO_SLUG_CHARS / 2
    {
        &truncated[..cut]
    } else {
        truncated.as_str()
    };

    let result = bounded.trim_matches('-');
    if result.is_empty() {
        None
    } else {
        Some(result.to_owned())
    }
}

/// Returns `true` when no explicit key is given and `content` is a single word,
/// which `bd remember` rejects unless `--key` is supplied.
pub fn is_single_word_without_key(key: &str, content: &str) -> bool {
    if !key.trim().is_empty() {
        return false;
    }
    content.split_whitespace().count() == 1
}

/// Split a memory key at the last `.`, `/`, or `:` so the UI can mute the prefix
/// and emphasize the leaf segment.
///
/// The returned prefix includes the delimiter so concatenating `prefix` and `leaf`
/// reproduces `key` verbatim. Returns `(None, key)` when there is no delimiter or
/// when the delimiter is the final character of `key`.
pub fn split_key_prefix(key: &str) -> (Option<&str>, &str) {
    let Some((idx, ch)) = key.rmatch_indices(['.', '/', ':']).next() else {
        return (None, key);
    };
    let split_at = idx + ch.len();
    if split_at >= key.len() {
        return (None, key);
    }
    let (prefix, leaf) = key.split_at(split_at);
    (Some(prefix), leaf)
}

/// Collapse newlines and common Markdown markers into a clean single-line preview.
pub fn plain_text_preview(value: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut combined = String::new();
    for raw_line in value.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with("```") || line.starts_with("~~~") {
            continue;
        }
        line = strip_markdown_line_prefix(line);
        if line.is_empty() {
            continue;
        }
        let cleaned = strip_inline_markdown(line);
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        for word in cleaned.split_whitespace() {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(word);
        }
    }

    if combined.chars().count() <= max_chars {
        return combined;
    }

    if max_chars == 1 {
        return "…".to_owned();
    }

    let mut out: String = combined.chars().take(max_chars - 1).collect();
    while out.ends_with(char::is_whitespace) {
        out.pop();
    }
    out.push('…');
    out
}

fn strip_markdown_line_prefix(mut line: &str) -> &str {
    loop {
        let before = line;
        if line.starts_with('#') {
            let hashes = line.trim_start_matches('#');
            if hashes.len() < line.len()
                && (hashes.is_empty() || hashes.starts_with(char::is_whitespace))
            {
                line = hashes.trim_start();
            }
        } else if let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        } else if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
        {
            line = rest.trim_start();
            if let Some(cb) = line
                .strip_prefix("[ ] ")
                .or_else(|| line.strip_prefix("[x] "))
                .or_else(|| line.strip_prefix("[X] "))
            {
                line = cb.trim_start();
            }
        } else {
            let digit_len = line.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digit_len > 0 {
                let after_digits = &line[digit_len..];
                if let Some(rest) = after_digits
                    .strip_prefix(". ")
                    .or_else(|| after_digits.strip_prefix(") "))
                {
                    line = rest.trim_start();
                }
            }
        }
        if line == before {
            break;
        }
    }
    line
}

fn strip_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        // Simplify Markdown links `[label](url)` -> `label`.
        if ch == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let cb = i + 1 + close_bracket;
            if cb + 1 < chars.len()
                && chars[cb + 1] == '('
                && let Some(close_paren) = chars[cb + 2..].iter().position(|&c| c == ')')
            {
                for &label_ch in &chars[i + 1..cb] {
                    out.push(label_ch);
                }
                i = cb + 2 + close_paren + 1;
                continue;
            }
        }

        // Skip common emphasis / inline code markers.
        if matches!(ch, '`' | '*' | '~') {
            i += 1;
            continue;
        }
        if ch == '_' && i + 1 < chars.len() && chars[i + 1] == '_' {
            i += 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }

    out
}

/// Format a byte count for human display (`248 B`, `4.2 KB`, `1.1 MB`).
pub fn format_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

/// Format a shell-safe `bd recall <key>` command string.
///
/// Keys starting with `-` are separated with `--`, and keys containing spaces or shell
/// metacharacters are POSIX single-quoted.
pub fn format_recall_cli(key: &str) -> String {
    let needs_quoting = key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':'));
    let formatted_key = if needs_quoting {
        shell_single_quote(key)
    } else {
        key.to_owned()
    };

    if key.starts_with('-') {
        format!("bd recall -- {formatted_key}")
    } else {
        format!("bd recall {formatted_key}")
    }
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Filter memories across `scope` with case-insensitive substring matching on
/// `key`, `value`, and `project_name`, grouped by project (pinned-first, then alphabetical).
///
/// Items inside each group are sorted lexicographically by key. Projects with zero
/// matching memories are omitted.
pub fn filter_and_group_memories(
    store: &UnifiedStore,
    scope: &ProjectScope,
    query: &str,
) -> Vec<ProjectMemoryGroup> {
    let needle = query.trim().to_lowercase();
    let mut groups = Vec::new();

    for (project_id, snapshot) in store.projects() {
        if let ProjectScope::SingleProject(scoped_id) = scope
            && scoped_id != project_id
        {
            continue;
        }

        let project_name = &snapshot.config.name;
        let project_matches = needle.is_empty() || project_name.to_lowercase().contains(&needle);

        let items: Vec<MemoryRow> = snapshot
            .memories
            .values()
            .filter(|entry| {
                project_matches
                    || entry.key.to_lowercase().contains(&needle)
                    || entry.value.to_lowercase().contains(&needle)
            })
            .map(|entry| MemoryRow {
                key: MemoryKey::new(project_id, &entry.key),
                project_name: project_name.clone(),
                project_color: snapshot.config.color,
                entry: entry.clone(),
            })
            .collect();

        if items.is_empty() {
            continue;
        }

        groups.push(ProjectMemoryGroup {
            project_id: project_id.clone(),
            project_name: project_name.clone(),
            project_color: snapshot.config.color,
            pinned: snapshot.config.pinned,
            budget_chars: snapshot.memory_budget_chars,
            corpus_bytes: store.project_corpus_bytes(project_id),
            items,
        });
    }

    groups.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                a.project_name
                    .to_lowercase()
                    .cmp(&b.project_name.to_lowercase())
            })
            .then_with(|| a.project_id.cmp(&b.project_id))
    });

    groups
}

/// Filter non-memory KV store entries across `scope` with case-insensitive substring
/// matching on `key`, `value`, and `project_name`.
pub fn filter_kv_entries(store: &UnifiedStore, scope: &ProjectScope, query: &str) -> Vec<KvRow> {
    let needle = query.trim().to_lowercase();
    let mut rows = Vec::new();

    for (project_id, snapshot) in store.projects() {
        if let ProjectScope::SingleProject(scoped_id) = scope
            && scoped_id != project_id
        {
            continue;
        }

        let project_name = &snapshot.config.name;
        let project_matches = needle.is_empty() || project_name.to_lowercase().contains(&needle);

        for entry in snapshot.kv_entries.values() {
            if project_matches
                || entry.key.to_lowercase().contains(&needle)
                || entry.value.to_lowercase().contains(&needle)
            {
                rows.push(KvRow {
                    project_id: project_id.clone(),
                    project_name: project_name.clone(),
                    project_color: snapshot.config.color,
                    entry: entry.clone(),
                });
            }
        }
    }

    rows.sort_by(|a, b| {
        a.project_name
            .to_lowercase()
            .cmp(&b.project_name.to_lowercase())
            .then_with(|| a.project_id.cmp(&b.project_id))
            .then_with(|| a.entry.key.cmp(&b.entry.key))
    });

    rows
}

/// Pretty-print a raw KV value if it is a valid JSON object or array.
pub fn try_pretty_json(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    match value {
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
            serde_json::to_string_pretty(&value).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::KnowledgeSnapshot;
    use crate::config::ProjectConfig;
    use chrono::Utc;
    use std::path::PathBuf;

    fn make_project(id: &str, name: &str, color: ProjectColor, pinned: bool) -> ProjectConfig {
        ProjectConfig {
            id: id.to_owned(),
            name: name.to_owned(),
            path: PathBuf::from(format!("/tmp/{id}")),
            color,
            pinned,
            enabled: true,
            prefix: Some(id.to_owned()),
        }
    }

    #[test]
    fn budget_status_thresholds_and_projection() {
        assert_eq!(compute_budget_status(500, None), None);
        assert_eq!(compute_budget_status(500, Some(0)), None);

        assert_eq!(
            compute_budget_status(799, Some(1000)),
            Some(BudgetStatus {
                used_bytes: 799,
                limit_bytes: 1000,
                percent: 79,
                level: BudgetLevel::Ok,
            })
        );
        assert_eq!(
            compute_budget_status(800, Some(1000)),
            Some(BudgetStatus {
                used_bytes: 800,
                limit_bytes: 1000,
                percent: 80,
                level: BudgetLevel::Warning,
            })
        );
        assert_eq!(
            compute_budget_status(999, Some(1000)),
            Some(BudgetStatus {
                used_bytes: 999,
                limit_bytes: 1000,
                percent: 99,
                level: BudgetLevel::Warning,
            })
        );
        assert_eq!(
            compute_budget_status(1000, Some(1000)),
            Some(BudgetStatus {
                used_bytes: 1000,
                limit_bytes: 1000,
                percent: 100,
                level: BudgetLevel::Exceeded,
            })
        );
        assert_eq!(
            compute_budget_status(1250, Some(1000)),
            Some(BudgetStatus {
                used_bytes: 1250,
                limit_bytes: 1000,
                percent: 125,
                level: BudgetLevel::Exceeded,
            })
        );
        // Fractional threshold: 800 / 1001 is 79.92% -> Ok, 801 / 1001 is 80.02% -> Warning.
        assert_eq!(
            compute_budget_status(800, Some(1001)).unwrap().level,
            BudgetLevel::Ok
        );
        assert_eq!(
            compute_budget_status(801, Some(1001)).unwrap().level,
            BudgetLevel::Warning
        );

        // New entry adds key + value bytes.
        assert_eq!(projected_corpus_bytes(100, None, "abc", "12345"), 108);
        // Overwrite replaces existing entry bytes cleanly (shrink or grow).
        let existing = MemoryEntry {
            key: "abc".to_owned(),
            value: "1234567890".to_owned(),
        };
        assert_eq!(
            projected_corpus_bytes(100, Some(&existing), "abc", "12"),
            92
        );
        assert_eq!(
            projected_corpus_bytes(100, Some(&existing), "abc", "123456789012"),
            102
        );
        // Saturating subtraction guards against stale totals.
        assert_eq!(projected_corpus_bytes(5, Some(&existing), "k", "v"), 2);
    }

    #[test]
    fn auto_slug_and_single_word_guardrail() {
        assert_eq!(preview_auto_slug(""), None);
        assert_eq!(preview_auto_slug("singleword"), None);
        assert_eq!(preview_auto_slug("  only-one  "), None);
        assert_eq!(preview_auto_slug("! ?"), None);
        assert_eq!(
            preview_auto_slug("Always use BD_JSON_ENVELOPE=1 for kv list"),
            Some("always-use-bd-json-envelope-1-for-kv-list".to_owned())
        );

        let long = "always serialize embedded dolt commands through repo actor queue and never spawn concurrent readers";
        let slug = preview_auto_slug(long).expect("should generate slug");
        assert!(slug.len() <= MAX_AUTO_SLUG_CHARS);
        assert!(!slug.ends_with('-'));
        assert!(slug.starts_with("always-serialize-embedded-dolt"));

        assert!(is_single_word_without_key("", "hello"));
        assert!(is_single_word_without_key("   ", "  hello  "));
        assert!(!is_single_word_without_key("my-key", "hello"));
        assert!(!is_single_word_without_key("", "two words"));
        assert!(!is_single_word_without_key("", "   "));
    }

    #[test]
    fn split_key_prefix_handles_delimiters_and_edges() {
        assert_eq!(
            split_key_prefix("arch.dolt.lock"),
            (Some("arch.dolt."), "lock")
        );
        assert_eq!(
            split_key_prefix("team/ops:retry"),
            (Some("team/ops:"), "retry")
        );
        assert_eq!(split_key_prefix("a:b/c.d"), (Some("a:b/c."), "d"));
        assert_eq!(split_key_prefix("a.b:c/d"), (Some("a.b:c/"), "d"));
        assert_eq!(split_key_prefix("simple-key"), (None, "simple-key"));
        assert_eq!(split_key_prefix("trailing."), (None, "trailing."));
        assert_eq!(split_key_prefix(""), (None, ""));
    }

    #[test]
    fn plain_text_preview_strips_markdown_and_truncates() {
        let md = "## Heading\n\n- [x] Always use `BD_JSON_ENVELOPE=1`\n> See [docs](https://example.com) for **details**\n```sh\necho hi\n```\n";
        assert_eq!(
            plain_text_preview(md, 200),
            "Heading Always use BD_JSON_ENVELOPE=1 See docs for details echo hi"
        );
        assert_eq!(plain_text_preview("one\n\ntwo\nthree", 9), "one two…");
        assert_eq!(plain_text_preview("abcdef", 4), "abc…");
        assert_eq!(plain_text_preview("abcdef", 0), "");
        assert_eq!(plain_text_preview("abcdef", 1), "…");
    }

    #[test]
    fn format_bytes_and_recall_cli_quoting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(248), "248 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(4301), "4.2 KB");
        assert_eq!(format_bytes(1_153_434), "1.1 MB");

        assert_eq!(
            format_recall_cli("arch.dolt.lock"),
            "bd recall arch.dolt.lock"
        );
        assert_eq!(format_recall_cli("team/ops:1"), "bd recall team/ops:1");
        assert_eq!(format_recall_cli("my key"), "bd recall 'my key'");
        assert_eq!(format_recall_cli("a'b"), "bd recall 'a'\\''b'");
        assert_eq!(format_recall_cli("-leading"), "bd recall -- -leading");
        assert_eq!(
            format_recall_cli("--flag with $VAR"),
            "bd recall -- '--flag with $VAR'"
        );
        assert_eq!(format_recall_cli(""), "bd recall ''");
    }

    #[test]
    fn filter_and_group_memories_orders_pinned_first_and_matches_fields() {
        let mut store = UnifiedStore::new();
        let now = Utc::now();

        store.upsert_project_snapshot(
            make_project("z-proj", "Zeta", ProjectColor::Indigo, false),
            vec![],
            vec![],
            vec![],
            now,
        );
        store.upsert_project_snapshot(
            make_project("a-proj", "Alpha", ProjectColor::Emerald, false),
            vec![],
            vec![],
            vec![],
            now,
        );
        store.upsert_project_snapshot(
            make_project("p-proj", "Pinned Repo", ProjectColor::Amber, true),
            vec![],
            vec![],
            vec![],
            now,
        );

        store.upsert_project_memories(
            "z-proj",
            KnowledgeSnapshot {
                memories: vec![
                    MemoryEntry {
                        key: "zeta.cache".into(),
                        value: "Flush Redis on deploy".into(),
                    },
                    MemoryEntry {
                        key: "arch.dolt".into(),
                        value: "Serialize via RepoActor".into(),
                    },
                ],
                kv_entries: vec![KvEntry {
                    key: "schema_version".into(),
                    value: "1".into(),
                }],
            },
            Some(2000),
            now,
        );
        store.upsert_project_memories(
            "a-proj",
            KnowledgeSnapshot {
                memories: vec![MemoryEntry {
                    key: "build.flags".into(),
                    value: "Use --all-features".into(),
                }],
                kv_entries: vec![KvEntry {
                    key: "meta".into(),
                    value: r#"{"env":"dev","count":2}"#.into(),
                }],
            },
            None,
            now,
        );
        store.upsert_project_memories(
            "p-proj",
            KnowledgeSnapshot {
                memories: vec![MemoryEntry {
                    key: "ops.alert".into(),
                    value: "Check Dolt locks first".into(),
                }],
                kv_entries: vec![],
            },
            Some(500),
            now,
        );

        // All Projects, empty query: pinned first, then Alpha, then Zeta; items sorted by key.
        let groups = filter_and_group_memories(&store, &ProjectScope::AllProjects, "");
        let order: Vec<&str> = groups.iter().map(|g| g.project_id.as_str()).collect();
        assert_eq!(order, vec!["p-proj", "a-proj", "z-proj"]);
        assert_eq!(
            groups[2]
                .items
                .iter()
                .map(|r| r.key.key.as_str())
                .collect::<Vec<_>>(),
            vec!["arch.dolt", "zeta.cache"]
        );

        // Case-insensitive match across key + value ("dolt").
        let dolt_groups = filter_and_group_memories(&store, &ProjectScope::AllProjects, "DOLT");
        assert_eq!(dolt_groups.len(), 2);
        assert_eq!(dolt_groups[0].project_id, "p-proj");
        assert_eq!(dolt_groups[1].project_id, "z-proj");
        assert_eq!(dolt_groups[1].items.len(), 1);
        assert_eq!(dolt_groups[1].items[0].key.key, "arch.dolt");
        // Corpus bytes remain the full project total even while filtered.
        assert_eq!(
            dolt_groups[1].corpus_bytes,
            store.project_corpus_bytes("z-proj")
        );

        // Match by project name.
        let alpha_groups = filter_and_group_memories(&store, &ProjectScope::AllProjects, "alpha");
        assert_eq!(alpha_groups.len(), 1);
        assert_eq!(alpha_groups[0].project_id, "a-proj");
        assert_eq!(alpha_groups[0].items.len(), 1);

        // Single-project scope restricts results.
        let single =
            filter_and_group_memories(&store, &ProjectScope::SingleProject("a-proj".into()), "");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].project_id, "a-proj");

        // KV filtering.
        let kv_all = filter_kv_entries(&store, &ProjectScope::AllProjects, "");
        assert_eq!(kv_all.len(), 2);
        assert_eq!(kv_all[0].project_id, "a-proj");
        assert_eq!(kv_all[1].project_id, "z-proj");

        let kv_filtered = filter_kv_entries(&store, &ProjectScope::AllProjects, "SCHEMA");
        assert_eq!(kv_filtered.len(), 1);
        assert_eq!(kv_filtered[0].entry.key, "schema_version");
    }

    #[test]
    fn try_pretty_json_only_formats_objects_and_arrays() {
        assert_eq!(
            try_pretty_json(r#"{"a":1,"b":[2,3]}"#),
            Some("{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}".to_owned())
        );
        assert_eq!(try_pretty_json("[1,2]"), Some("[\n  1,\n  2\n]".to_owned()));
        assert_eq!(try_pretty_json("42"), None);
        assert_eq!(try_pretty_json("\"hello\""), None);
        assert_eq!(try_pretty_json("true"), None);
        assert_eq!(try_pretty_json("null"), None);
        assert_eq!(try_pretty_json("{not valid json}"), None);
    }
}
