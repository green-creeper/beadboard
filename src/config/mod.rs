//! Workspace configuration, multi-project repository discovery, and `bd` CLI resolution.

mod bd_path;
mod discovery;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

static NEXT_TEMP_CONFIG_ID: AtomicU64 = AtomicU64::new(0);

pub use bd_path::{
    BdPreflight, BdVersion, MIN_BD_VERSION, candidate_bd_paths, check_bd_preflight,
    check_bd_preflight_async, parse_bd_version, resolve_bd_binary,
};
pub use discovery::{
    DEFAULT_SCAN_MAX_DEPTH, DiscoveredRepo, SKIP_DIRS, discover_beads_repos,
    discover_beads_repos_async, infer_repo_prefix,
};

pub const DEFAULT_POLL_INTERVAL_SECS: u64 = 15;

fn default_poll_interval_secs() -> u64 {
    DEFAULT_POLL_INTERVAL_SECS
}

fn default_true() -> bool {
    true
}

/// Curated 8-color deterministic palette for multi-project identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProjectColor {
    #[default]
    Indigo,
    Emerald,
    Amber,
    Rose,
    Cyan,
    Violet,
    Orange,
    Slate,
}

impl ProjectColor {
    pub const ALL: [ProjectColor; 8] = [
        Self::Indigo,
        Self::Emerald,
        Self::Amber,
        Self::Rose,
        Self::Cyan,
        Self::Violet,
        Self::Orange,
        Self::Slate,
    ];

    /// Deterministically pick a color from the 8-color palette.
    pub fn for_index(idx: usize) -> Self {
        Self::ALL[idx % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Indigo => "Indigo",
            Self::Emerald => "Emerald",
            Self::Amber => "Amber",
            Self::Rose => "Rose",
            Self::Cyan => "Cyan",
            Self::Violet => "Violet",
            Self::Orange => "Orange",
            Self::Slate => "Slate",
        }
    }

    /// Primary accent hex string for Light mode.
    pub fn hex_light(self) -> &'static str {
        match self {
            Self::Indigo => "#4F46E5",
            Self::Emerald => "#059669",
            Self::Amber => "#D97706",
            Self::Rose => "#E11D48",
            Self::Cyan => "#0891B2",
            Self::Violet => "#7C3AED",
            Self::Orange => "#EA580C",
            Self::Slate => "#475569",
        }
    }

    /// Primary accent hex string for Dark mode.
    pub fn hex_dark(self) -> &'static str {
        match self {
            Self::Indigo => "#818CF8",
            Self::Emerald => "#34D399",
            Self::Amber => "#FBBF24",
            Self::Rose => "#FB7185",
            Self::Cyan => "#22D3EE",
            Self::Violet => "#A78BFA",
            Self::Orange => "#FB923C",
            Self::Slate => "#94A3B8",
        }
    }

    /// Soft tinted background hex string for Light mode.
    pub fn tint_hex_light(self) -> &'static str {
        match self {
            Self::Indigo => "#EEF2FF",
            Self::Emerald => "#ECFDF5",
            Self::Amber => "#FFFBEB",
            Self::Rose => "#FFF1F2",
            Self::Cyan => "#ECFEFF",
            Self::Violet => "#F5F3FF",
            Self::Orange => "#FFF7ED",
            Self::Slate => "#F1F5F9",
        }
    }

    /// Deep tinted background hex string for Dark mode.
    pub fn tint_hex_dark(self) -> &'static str {
        match self {
            Self::Indigo => "#1E1B4B",
            Self::Emerald => "#064E3B",
            Self::Amber => "#451A03",
            Self::Rose => "#4C0519",
            Self::Cyan => "#164E63",
            Self::Violet => "#2E1065",
            Self::Orange => "#431407",
            Self::Slate => "#1E293B",
        }
    }

    /// Primary accent RGB value (`0xRRGGBB`) for Light mode.
    pub fn rgb_light(self) -> u32 {
        match self {
            Self::Indigo => 0x4F46E5,
            Self::Emerald => 0x059669,
            Self::Amber => 0xD97706,
            Self::Rose => 0xE11D48,
            Self::Cyan => 0x0891B2,
            Self::Violet => 0x7C3AED,
            Self::Orange => 0xEA580C,
            Self::Slate => 0x475569,
        }
    }

    /// Primary accent RGB value (`0xRRGGBB`) for Dark mode.
    pub fn rgb_dark(self) -> u32 {
        match self {
            Self::Indigo => 0x818CF8,
            Self::Emerald => 0x34D399,
            Self::Amber => 0xFBBF24,
            Self::Rose => 0xFB7185,
            Self::Cyan => 0x22D3EE,
            Self::Violet => 0xA78BFA,
            Self::Orange => 0xFB923C,
            Self::Slate => 0x94A3B8,
        }
    }
}

/// Application appearance preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Default workspace view opened on launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DefaultView {
    #[default]
    Tree,
    Board,
    Focus,
    Graph,
    Epics,
    Knowledge,
}

/// Configuration for a single registered Beads repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// Stable slug identifier unique within `AppConfig::projects`.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub color: ProjectColor,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

/// Persistent application configuration stored at `~/.config/beadboard/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub projects: Vec<ProjectConfig>,
    pub scan_roots: Vec<PathBuf>,
    pub theme_mode: ThemeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_actor: Option<String>,
    pub human_allowlist: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bd_path: Option<PathBuf>,
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u64,
    pub show_archived: bool,
    pub default_view: DefaultView,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            scan_roots: Vec::new(),
            theme_mode: ThemeMode::System,
            human_actor: None,
            human_allowlist: Vec::new(),
            bd_path: None,
            poll_interval_secs: DEFAULT_POLL_INTERVAL_SECS,
            show_archived: false,
            default_view: DefaultView::Tree,
        }
    }
}

/// Return the default configuration path (`~/.config/beadboard/config.toml`,
/// honoring `XDG_CONFIG_HOME` when set).
pub fn default_config_path() -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("beadboard").join("config.toml"));
    }
    let home = directories::BaseDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .context("could not determine user home directory")?;
    Ok(home.join(".config").join("beadboard").join("config.toml"))
}

/// Convert a display name into a stable lowercase ASCII slug.
pub fn slugify_project_id(input: &str) -> String {
    let mut slug = String::with_capacity(input.len());
    let mut last_dash = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }

    if slug.is_empty() {
        "project".to_string()
    } else {
        slug
    }
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl AppConfig {
    /// Load configuration from `~/.config/beadboard/config.toml`.
    /// Returns `AppConfig::default()` if the file does not exist yet.
    pub fn load() -> Result<Self> {
        let path = default_config_path()?;
        Self::load_from_path(&path)
    }

    /// Save configuration to `~/.config/beadboard/config.toml`.
    pub fn save(&self) -> Result<()> {
        let path = default_config_path()?;
        self.save_to_path(&path)
    }

    /// Load configuration from an explicit TOML file path.
    /// Returns `AppConfig::default()` if `path` does not exist.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        let config: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML config {}", path.display()))?;
        Ok(config)
    }

    /// Persist configuration to an explicit TOML file path, creating parent directories
    /// and writing atomically via a temporary sibling file.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create config directory {}", parent.display())
            })?;
        }
        let serialized =
            toml::to_string_pretty(self).context("failed to serialize config to TOML")?;

        let seq = NEXT_TEMP_CONFIG_ID.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp-{}-{seq}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, serialized)
            .with_context(|| format!("failed to write temp config file {}", tmp_path.display()))?;
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "failed to move temp config {} to {}",
                    tmp_path.display(),
                    path.display()
                )
            });
        }
        Ok(())
    }

    /// Return the next deterministic color based on the current project count.
    pub fn next_color(&self) -> ProjectColor {
        ProjectColor::for_index(self.projects.len())
    }

    /// Find a project by its stable slug ID.
    pub fn project_by_id(&self, id: &str) -> Option<&ProjectConfig> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// Find a project by path (matching canonicalized paths when possible).
    pub fn project_by_path(&self, path: &Path) -> Option<&ProjectConfig> {
        let needle = canonical_or_owned(path);
        self.projects
            .iter()
            .find(|p| p.path == path || canonical_or_owned(&p.path) == needle)
    }

    /// Add a new project or update an existing project matched by path.
    ///
    /// When updating an existing project matched by path (canonicalized when possible),
    /// its original stable `id` is preserved. When adding a new distinct path whose
    /// `id` is empty or collides with another project's `id`, a unique slug is generated.
    pub fn add_or_update_project(&mut self, mut project: ProjectConfig) -> &ProjectConfig {
        let needle_path = canonical_or_owned(&project.path);
        let existing_idx = self
            .projects
            .iter()
            .position(|p| p.path == project.path || canonical_or_owned(&p.path) == needle_path);

        if let Some(idx) = existing_idx {
            let existing_id = self.projects[idx].id.clone();
            project.id = existing_id;
            self.projects[idx] = project;
            return &self.projects[idx];
        }

        let base = if project.id.trim().is_empty() {
            slugify_project_id(&project.name)
        } else {
            slugify_project_id(&project.id)
        };
        project.id = self.allocate_unique_id(&base);
        self.projects.push(project);
        self.projects.last().expect("just pushed project")
    }

    /// Remove a project by its ID. Returns the removed project if found.
    pub fn remove_project(&mut self, id: &str) -> Option<ProjectConfig> {
        let idx = self.projects.iter().position(|p| p.id == id)?;
        Some(self.projects.remove(idx))
    }

    /// Toggle a project's pinned state. Returns the new pinned state if found.
    pub fn toggle_pin(&mut self, id: &str) -> Option<bool> {
        let project = self.projects.iter_mut().find(|p| p.id == id)?;
        project.pinned = !project.pinned;
        Some(project.pinned)
    }

    /// Update a project's color. Returns `true` if the project was found.
    pub fn set_project_color(&mut self, id: &str, color: ProjectColor) -> bool {
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == id) {
            project.color = color;
            true
        } else {
            false
        }
    }

    /// Register a scan root directory if not already present (deduplicated by canonical path).
    pub fn add_scan_root(&mut self, root: PathBuf) -> bool {
        let needle = canonical_or_owned(&root);
        if self
            .scan_roots
            .iter()
            .any(|existing| existing == &root || canonical_or_owned(existing) == needle)
        {
            return false;
        }
        self.scan_roots.push(root);
        true
    }

    /// Check whether `actor` matches the configured human actor or allowlist
    /// (case-insensitive, trimmed).
    pub fn is_human_actor(&self, actor: &str) -> bool {
        let normalized = actor.trim();
        if normalized.is_empty() {
            return false;
        }

        if let Some(human) = self.human_actor.as_deref() {
            let h = human.trim();
            if !h.is_empty() && h.eq_ignore_ascii_case(normalized) {
                return true;
            }
        }

        self.human_allowlist.iter().any(|entry| {
            let e = entry.trim();
            !e.is_empty() && e.eq_ignore_ascii_case(normalized)
        })
    }

    fn allocate_unique_id(&self, base: &str) -> String {
        if !self.projects.iter().any(|p| p.id == base) {
            return base.to_string();
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if !self.projects.iter().any(|p| p.id == candidate) {
                return candidate;
            }
            suffix += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "beadboard-config-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn toml_round_trip_default_config() {
        let dir = temp_dir("default-rt");
        let path = dir.join("nested").join("config.toml");

        let original = AppConfig::default();
        original.save_to_path(&path).unwrap();
        let loaded = AppConfig::load_from_path(&path).unwrap();

        assert_eq!(loaded, original);
        assert_eq!(loaded.poll_interval_secs, 15);
        assert!(!loaded.show_archived);
        assert_eq!(loaded.theme_mode, ThemeMode::System);
        assert_eq!(loaded.default_view, DefaultView::Tree);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_round_trip_populated_config() {
        let dir = temp_dir("populated-rt");
        let path = dir.join("config.toml");

        let original = AppConfig {
            projects: vec![
                ProjectConfig {
                    id: "beadboard".into(),
                    name: "Beadboard".into(),
                    path: PathBuf::from("/tmp/beadboard"),
                    color: ProjectColor::Indigo,
                    pinned: true,
                    enabled: true,
                    prefix: Some("bb".into()),
                },
                ProjectConfig {
                    id: "slam".into(),
                    name: "SLAM".into(),
                    path: PathBuf::from("/tmp/slam"),
                    color: ProjectColor::Emerald,
                    pinned: false,
                    enabled: false,
                    prefix: None,
                },
            ],
            scan_roots: vec![PathBuf::from("/tmp/personal")],
            theme_mode: ThemeMode::Dark,
            human_actor: Some("Andrii".into()),
            human_allowlist: vec!["alice".into(), "Lead Dev".into()],
            bd_path: Some(PathBuf::from("/opt/homebrew/bin/bd")),
            poll_interval_secs: 30,
            show_archived: true,
            default_view: DefaultView::Board,
        };

        original.save_to_path(&path).unwrap();
        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_returns_default() {
        let dir = temp_dir("missing");
        let path = dir.join("does-not-exist.toml");
        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded, AppConfig::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("config.toml");
        fs::write(&path, "theme_mode = \"light\"\n").unwrap();

        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded.theme_mode, ThemeMode::Light);
        assert_eq!(loaded.poll_interval_secs, 15);
        assert_eq!(loaded.default_view, DefaultView::Tree);
        assert!(loaded.projects.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_add_dedup_pin_color_remove() {
        let dir = temp_dir("projects");
        let repo_a = dir.join("repo-a");
        let repo_b = dir.join("nested").join("repo-a");
        fs::create_dir_all(&repo_a).unwrap();
        fs::create_dir_all(&repo_b).unwrap();

        let mut cfg = AppConfig::default();

        let added_a = cfg.add_or_update_project(ProjectConfig {
            id: String::new(),
            name: "Repo A".into(),
            path: repo_a.clone(),
            color: ProjectColor::for_index(0),
            pinned: false,
            enabled: true,
            prefix: Some("ra".into()),
        });
        assert_eq!(added_a.id, "repo-a");

        // Adding same path via a non-canonical equivalent updates in place and keeps stable ID.
        let alias_path = repo_a.join(".");
        let updated_a = cfg.add_or_update_project(ProjectConfig {
            id: "ignored-new-id".into(),
            name: "Repo A Renamed".into(),
            path: alias_path,
            color: ProjectColor::Rose,
            pinned: true,
            enabled: true,
            prefix: Some("raa".into()),
        });
        assert_eq!(updated_a.id, "repo-a");
        assert_eq!(updated_a.name, "Repo A Renamed");
        assert_eq!(updated_a.color, ProjectColor::Rose);
        assert_eq!(cfg.projects.len(), 1);

        // Adding a distinct path with the same slug disambiguates ID.
        let added_b = cfg.add_or_update_project(ProjectConfig {
            id: "repo-a".into(),
            name: "Repo A Copy".into(),
            path: repo_b,
            color: ProjectColor::Cyan,
            pinned: false,
            enabled: true,
            prefix: None,
        });
        assert_eq!(added_b.id, "repo-a-2");
        assert_eq!(cfg.projects.len(), 2);

        // Pin toggle and color update.
        assert_eq!(cfg.toggle_pin("repo-a"), Some(false));
        assert_eq!(cfg.toggle_pin("repo-a"), Some(true));
        assert_eq!(cfg.toggle_pin("missing"), None);

        assert!(cfg.set_project_color("repo-a-2", ProjectColor::Violet));
        assert_eq!(
            cfg.project_by_id("repo-a-2").unwrap().color,
            ProjectColor::Violet
        );
        assert!(!cfg.set_project_color("missing", ProjectColor::Slate));

        // Remove.
        let removed = cfg.remove_project("repo-a");
        assert_eq!(removed.unwrap().name, "Repo A Renamed");
        assert_eq!(cfg.projects.len(), 1);
        assert!(cfg.remove_project("repo-a").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_color_palette_wraps_and_has_hex_values() {
        assert_eq!(ProjectColor::ALL.len(), 8);
        assert_eq!(ProjectColor::for_index(0), ProjectColor::Indigo);
        assert_eq!(ProjectColor::for_index(7), ProjectColor::Slate);
        assert_eq!(ProjectColor::for_index(8), ProjectColor::Indigo);

        for color in ProjectColor::ALL {
            assert!(color.hex_light().starts_with('#'));
            assert!(color.hex_dark().starts_with('#'));
            assert!(color.tint_hex_light().starts_with('#'));
            assert!(color.tint_hex_dark().starts_with('#'));
        }
    }

    #[test]
    fn human_actor_and_allowlist_matching() {
        let cfg = AppConfig {
            human_actor: Some("Andrii".into()),
            human_allowlist: vec!["alice".into(), "  Bob  ".into(), "".into()],
            ..Default::default()
        };

        assert!(cfg.is_human_actor("andrii"));
        assert!(cfg.is_human_actor(" ANDRII "));
        assert!(cfg.is_human_actor("Alice"));
        assert!(cfg.is_human_actor("bob"));
        assert!(!cfg.is_human_actor("claude-agent"));
        assert!(!cfg.is_human_actor(""));
        assert!(!cfg.is_human_actor("   "));
    }

    #[test]
    fn slugify_handles_punctuation_and_empty() {
        assert_eq!(slugify_project_id("My Cool Repo!"), "my-cool-repo");
        assert_eq!(slugify_project_id("  ---  "), "project");
        assert_eq!(slugify_project_id("SLAM_v2"), "slam-v2");
    }

    #[test]
    fn concurrent_save_to_path_does_not_collide() {
        let dir = temp_dir("concurrent-save");
        let path = dir.join("config.toml");
        let mut handles = Vec::new();
        for idx in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let cfg = AppConfig {
                    poll_interval_secs: 10 + idx,
                    ..Default::default()
                };
                cfg.save_to_path(&path).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert!((10..18).contains(&loaded.poll_interval_secs));
        let _ = fs::remove_dir_all(&dir);
    }
}
