//! Bounded multi-project `.beads/` repository discovery.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::ProjectColor;

/// Default maximum recursion depth when scanning root folders for `.beads/` repos.
pub const DEFAULT_SCAN_MAX_DEPTH: usize = 4;

/// Directory names skipped during bounded repository discovery.
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    "Library",
    ".Trash",
];

/// A discovered Beads repository candidate returned by folder scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredRepo {
    pub name: String,
    pub path: PathBuf,
    pub prefix: Option<String>,
    pub suggested_color: ProjectColor,
}

/// Asynchronously scan `roots` for directories containing `.beads/`.
pub async fn discover_beads_repos_async(
    roots: Vec<PathBuf>,
    max_depth: usize,
) -> Vec<DiscoveredRepo> {
    smol::unblock(move || discover_beads_repos(&roots, max_depth)).await
}

/// Scan `roots` up to `max_depth` levels deep for directories containing `.beads/`.
///
/// Deduplicates repositories by canonicalized path, skips heavy/irrelevant directories
/// listed in [`SKIP_DIRS`], and sorts results deterministically with palette color hints.
pub fn discover_beads_repos(roots: &[PathBuf], max_depth: usize) -> Vec<DiscoveredRepo> {
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut seen_repos: HashSet<PathBuf> = HashSet::new();
    let mut found: Vec<(String, PathBuf, Option<String>)> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        if visited_dirs.insert(canonical.clone()) {
            stack.push((canonical, 0));
        }
    }

    while let Some((dir, depth)) = stack.pop() {
        let beads_dir = dir.join(".beads");
        if beads_dir.is_dir() && seen_repos.insert(dir.clone()) {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| dir.to_string_lossy().into_owned());
            let prefix = infer_repo_prefix(&dir);
            found.push((name, dir.clone(), prefix));
        }

        if depth >= max_depth {
            continue;
        }

        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            // Do not follow symlinks to avoid cycles.
            if !file_type.is_dir() {
                continue;
            }

            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy();
            if name_str == ".beads" || SKIP_DIRS.iter().any(|skip| *skip == name_str.as_ref()) {
                continue;
            }

            let child_path = entry.path();
            let canonical_child = fs::canonicalize(&child_path).unwrap_or(child_path);
            if visited_dirs.insert(canonical_child.clone()) {
                stack.push((canonical_child, depth + 1));
            }
        }
    }

    found.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.1.cmp(&b.1))
    });

    found
        .into_iter()
        .enumerate()
        .map(|(idx, (name, path, prefix))| DiscoveredRepo {
            name,
            path,
            prefix,
            suggested_color: ProjectColor::for_index(idx),
        })
        .collect()
}

/// Infer a repository's issue prefix from `.beads/config.yaml` or `.beads/metadata.json`
/// without spawning the `bd` CLI.
pub fn infer_repo_prefix(repo_path: &Path) -> Option<String> {
    let beads_dir = repo_path.join(".beads");

    if let Ok(yaml) = fs::read_to_string(beads_dir.join("config.yaml"))
        && let Some(prefix) = parse_prefix_from_yaml(&yaml)
    {
        return Some(prefix);
    }

    if let Ok(json) = fs::read_to_string(beads_dir.join("metadata.json"))
        && let Some(prefix) = parse_prefix_from_metadata(&json)
    {
        return Some(prefix);
    }

    None
}

fn parse_prefix_from_yaml(yaml: &str) -> Option<String> {
    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let value_part = trimmed
            .strip_prefix("issue-prefix:")
            .or_else(|| trimmed.strip_prefix("issue_prefix:"));
        let Some(rest) = value_part else {
            continue;
        };

        let unquoted = strip_yaml_scalar(rest);
        if !unquoted.is_empty() {
            return Some(unquoted);
        }
    }
    None
}

fn strip_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(quoted) = trimmed.strip_prefix('"') {
        if let Some((inner, _)) = quoted.split_once('"') {
            return inner.trim().to_string();
        }
        return quoted.trim().to_string();
    }
    if let Some(quoted) = trimmed.strip_prefix('\'') {
        if let Some((inner, _)) = quoted.split_once('\'') {
            return inner.trim().to_string();
        }
        return quoted.trim().to_string();
    }
    let without_comment = trimmed
        .split_once('#')
        .map(|(before, _)| before)
        .unwrap_or(trimmed);
    without_comment.trim().to_string()
}

fn parse_prefix_from_metadata(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    for key in ["issue_prefix", "issue-prefix", "prefix", "dolt_database"] {
        if let Some(s) = value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "beadboard-discovery-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_beads_repo(path: &Path) {
        fs::create_dir_all(path.join(".beads")).unwrap();
    }

    #[test]
    fn discovers_repos_skips_ignored_dirs_and_respects_depth() {
        let root = temp_root("walk");

        // Depth 1: alpha with config.yaml issue-prefix
        let alpha = root.join("alpha");
        make_beads_repo(&alpha);
        fs::write(
            alpha.join(".beads/config.yaml"),
            "# commented issue-prefix: \"NOPE\"\nissue-prefix: \"ALPHA\" # inline comment\n",
        )
        .unwrap();

        // Depth 2: beta with metadata.json dolt_database
        let beta = root.join("group").join("beta");
        make_beads_repo(&beta);
        fs::write(
            beta.join(".beads/metadata.json"),
            r#"{"database":"dolt","dolt_database":"beta-db"}"#,
        )
        .unwrap();

        // Depth 3: gamma with metadata.json issue_prefix taking precedence over dolt_database
        let gamma = root.join("a").join("b").join("gamma");
        make_beads_repo(&gamma);
        fs::write(
            gamma.join(".beads/metadata.json"),
            r#"{"issue_prefix":"GM","dolt_database":"ignored"}"#,
        )
        .unwrap();

        // Too deep for max_depth = 2 (depth 3 is skipped when max_depth = 2)
        // Ignored heavy dirs must always be skipped
        make_beads_repo(&root.join("target").join("hidden-in-target"));
        make_beads_repo(&root.join("node_modules").join("hidden-in-nm"));
        make_beads_repo(&root.join(".git").join("hidden-in-git"));
        make_beads_repo(&root.join("dist").join("hidden-in-dist"));

        // Depth 4: should be found at max_depth = 4 but not max_depth = 2
        let deep = root.join("d1").join("d2").join("d3").join("deep-repo");
        make_beads_repo(&deep);

        // Duplicate roots should deduplicate cleanly
        let found_depth_2 = discover_beads_repos(&[root.clone(), root.clone()], 2);
        let names_2: Vec<&str> = found_depth_2.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names_2, vec!["alpha", "beta"]);
        assert_eq!(found_depth_2[0].prefix.as_deref(), Some("ALPHA"));
        assert_eq!(found_depth_2[1].prefix.as_deref(), Some("beta-db"));
        assert_eq!(found_depth_2[0].suggested_color, ProjectColor::Indigo);
        assert_eq!(found_depth_2[1].suggested_color, ProjectColor::Emerald);

        let found_depth_4 = discover_beads_repos(std::slice::from_ref(&root), 4);
        let names_4: Vec<&str> = found_depth_4.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names_4, vec!["alpha", "beta", "deep-repo", "gamma"]);
        assert_eq!(found_depth_4[2].prefix, None);
        assert_eq!(found_depth_4[3].prefix.as_deref(), Some("GM"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_root_returns_empty() {
        let missing = PathBuf::from("/tmp/beadboard-nonexistent-root-xyz-99999");
        assert!(discover_beads_repos(&[missing], DEFAULT_SCAN_MAX_DEPTH).is_empty());
    }

    #[test]
    fn yaml_prefix_handles_single_quotes_and_empty_value() {
        assert_eq!(
            parse_prefix_from_yaml("issue-prefix: 'SLAM'\n"),
            Some("SLAM".to_string())
        );
        assert_eq!(parse_prefix_from_yaml("issue-prefix: \"\"\n"), None);
        assert_eq!(parse_prefix_from_yaml("# issue-prefix: \"foo\"\n"), None);
        assert_eq!(
            parse_prefix_from_yaml("issue_prefix: bb\n"),
            Some("bb".to_string())
        );
    }
}
