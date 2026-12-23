//! First-run onboarding welcome canvas, repository discovery modal, and slim recovery banners.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::{
    ClipboardItem, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, SharedString, StatefulInteractiveElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::beads::watcher::RepoHealth;
use crate::config::{BdPreflight, DiscoveredRepo, MIN_BD_VERSION, ProjectConfig};
use crate::store::ProjectScope;
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ToastLevel;
use crate::ui::theme::BeadPalette;

const QUICK_SCAN_CANDIDATES: &[&str] = &["Personal", "Projects", "code"];
const INSTALL_BD_COMMAND: &str = "brew install beads";
const UPGRADE_BD_COMMAND: &str = "brew upgrade beads";

/// State for the multi-project repository discovery checklist modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryModalState {
    pub root: PathBuf,
    pub repos: Vec<DiscoveredRepo>,
    pub selected: HashSet<PathBuf>,
    pub already_connected: HashSet<PathBuf>,
}

impl DiscoveryModalState {
    /// Create a modal state with every discovered repository checked by default.
    pub fn new(root: PathBuf, repos: Vec<DiscoveredRepo>) -> Self {
        let selected = repos.iter().map(|r| r.path.clone()).collect();
        Self {
            root,
            repos,
            selected,
            already_connected: HashSet::new(),
        }
    }

    /// Create a modal state marking already-connected repositories (unchecked by default).
    pub fn with_existing_paths(
        root: PathBuf,
        repos: Vec<DiscoveredRepo>,
        existing_paths: &HashSet<PathBuf>,
    ) -> Self {
        let mut already_connected = HashSet::new();
        let mut selected = HashSet::new();

        for repo in &repos {
            let canonical = std::fs::canonicalize(&repo.path).unwrap_or_else(|_| repo.path.clone());
            if existing_paths.contains(&repo.path) || existing_paths.contains(&canonical) {
                already_connected.insert(repo.path.clone());
            } else {
                selected.insert(repo.path.clone());
            }
        }

        Self {
            root,
            repos,
            selected,
            already_connected,
        }
    }

    /// Toggle selection for the repository at `path`. Returns the new checked state.
    pub fn toggle_path(&mut self, path: &Path) -> bool {
        if self.selected.contains(path) {
            self.selected.remove(path);
            false
        } else {
            self.selected.insert(path.to_path_buf());
            true
        }
    }

    /// Toggle selection for the repository at `index`. Returns the new checked state, if valid.
    pub fn toggle_index(&mut self, index: usize) -> Option<bool> {
        let path = self.repos.get(index)?.path.clone();
        Some(self.toggle_path(&path))
    }

    /// Check whether `path` is currently selected.
    pub fn is_selected(&self, path: &Path) -> bool {
        self.selected.contains(path)
    }

    /// Check whether `path` was already registered before this scan.
    pub fn is_already_connected(&self, path: &Path) -> bool {
        self.already_connected.contains(path)
    }

    /// Select every discovered repository.
    pub fn select_all(&mut self) {
        self.selected = self.repos.iter().map(|r| r.path.clone()).collect();
    }

    /// Clear all repository selections.
    pub fn deselect_all(&mut self) {
        self.selected.clear();
    }

    /// Toggle between all-selected and none-selected.
    pub fn toggle_select_all(&mut self) {
        if self.all_selected() {
            self.deselect_all();
        } else {
            self.select_all();
        }
    }

    /// Number of currently checked repositories.
    pub fn selected_count(&self) -> usize {
        self.repos
            .iter()
            .filter(|r| self.selected.contains(&r.path))
            .count()
    }

    /// Returns `true` when there is at least one repo and all repos are checked.
    pub fn all_selected(&self) -> bool {
        !self.repos.is_empty() && self.selected_count() == self.repos.len()
    }

    /// Return the checked repositories in their deterministic display order.
    pub fn selected_repos(&self) -> Vec<DiscoveredRepo> {
        self.repos
            .iter()
            .filter(|r| self.selected.contains(&r.path))
            .cloned()
            .collect()
    }

    /// Format a repository path relative to the scanned `root` when possible.
    pub fn relative_display_path(&self, repo_path: &Path) -> String {
        if let Ok(rel) = repo_path.strip_prefix(&self.root) {
            let s = rel.to_string_lossy();
            if s.is_empty() {
                ".".to_owned()
            } else {
                s.into_owned()
            }
        } else {
            abbreviate_home(repo_path)
        }
    }
}

/// Active workspace recovery banner descriptors rendered above the main view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceBanner {
    BdMissing,
    BdTooOld {
        version: String,
        min_required: (u64, u64, u64),
    },
    RepoError {
        project_id: String,
        project_name: String,
        message: String,
    },
    EnableLivePolling {
        project_id: String,
        project_name: String,
        poll_interval_secs: u64,
    },
}

/// Compute the ordered list of recovery banners to display for the current workspace state.
///
/// Order: `bd` preflight issue → repo error(s) → dismissible `events-journal` upgrade prompt(s).
pub fn collect_workspace_banners(
    preflight: &BdPreflight,
    projects: &[ProjectConfig],
    scope: &ProjectScope,
    health_by_project: &HashMap<String, RepoHealth>,
    dismissed_polling: &HashSet<String>,
    poll_interval_secs: u64,
    include_preflight: bool,
) -> Vec<WorkspaceBanner> {
    let mut banners = Vec::new();

    if include_preflight {
        match preflight {
            BdPreflight::Ready { .. } => {}
            BdPreflight::NotFound { .. } => banners.push(WorkspaceBanner::BdMissing),
            BdPreflight::TooOld {
                version,
                min_required,
                ..
            } => banners.push(WorkspaceBanner::BdTooOld {
                version: version.to_string(),
                min_required: *min_required,
            }),
        }
    }

    let in_scope = |p: &ProjectConfig| -> bool {
        if !p.enabled {
            return false;
        }
        match scope {
            ProjectScope::AllProjects => true,
            ProjectScope::SingleProject(id) => p.id == *id,
        }
    };

    for project in projects.iter().filter(|p| in_scope(p)) {
        if let Some(RepoHealth::Error(msg)) = health_by_project.get(&project.id) {
            banners.push(WorkspaceBanner::RepoError {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                message: msg.clone(),
            });
        }
    }

    for project in projects.iter().filter(|p| in_scope(p)) {
        if dismissed_polling.contains(&project.id) {
            continue;
        }
        if matches!(
            health_by_project.get(&project.id),
            Some(RepoHealth::Polling { .. })
        ) {
            banners.push(WorkspaceBanner::EnableLivePolling {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                poll_interval_secs: poll_interval_secs.max(1),
            });
        }
    }

    banners
}

/// Filter standard quick-scan home subdirectories to those that actually exist on disk.
pub fn existing_quick_scan_dirs_under(home: &Path) -> Vec<(String, PathBuf)> {
    QUICK_SCAN_CANDIDATES
        .iter()
        .filter_map(|name| {
            let path = home.join(name);
            path.is_dir().then(|| (format!("~/{name}"), path))
        })
        .collect()
}

/// Return existing quick-scan directories under the current user's home directory.
pub fn existing_quick_scan_dirs() -> Vec<(String, PathBuf)> {
    let Some(base_dirs) = directories::BaseDirs::new() else {
        return Vec::new();
    };
    existing_quick_scan_dirs_under(base_dirs.home_dir())
}

/// Render the zero-state Welcome Canvas shown in the center pane when no repositories are configured.
pub fn render_welcome_canvas(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let quick_dirs = existing_quick_scan_dirs();
    let is_ready = matches!(app.bd_preflight, BdPreflight::Ready { .. });

    div()
        .id("onboarding-welcome-canvas")
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .overflow_y_scroll()
        .px_6()
        .py_8()
        .bg(palette.bg_canvas)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .w_full()
                .max_w(px(540.))
                .gap_5()
                // Header + icon mark
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(40.))
                                .rounded(px(10.))
                                .bg(palette.bg_selected)
                                .border_1()
                                .border_color(palette.accent_primary.alpha(0.30))
                                .text_size(px(20.))
                                .text_color(palette.accent_primary)
                                .child("◈"),
                        )
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("Connect your Beads repositories"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_secondary)
                                .child("Scan a folder to discover .beads/ repos in seconds, or add a single repository."),
                        ),
                )
                // `bd` CLI status pill (ready) OR diagnostic recovery card (missing / too old)
                .when(is_ready, |this| {
                    this.child(render_bd_ready_pill(&app.bd_preflight, palette))
                })
                .when(!is_ready, |this| {
                    this.child(render_bd_diagnostic_card(&app.bd_preflight, palette, cx))
                })
                // Primary / Secondary CTAs
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap_2p5()
                        .child(
                            Button::new("welcome-scan-folder")
                                .primary()
                                .icon(gpui_kit::assets::IconName::FolderSearch)
                                .label("Scan Folder for Repos")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    prompt_scan_folder(cx);
                                })),
                        )
                        .child(
                            Button::new("welcome-add-single")
                                .outline()
                                .icon(IconName::Plus)
                                .label("Add Single Repository")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    prompt_add_single_repo(cx);
                                })),
                        ),
                )
                // Quick-scan chips (only directories that exist on disk)
                .when(!quick_dirs.is_empty(), |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(palette.text_muted)
                                    .child("Quick scan"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .children(quick_dirs.into_iter().enumerate().map(
                                        |(idx, (label, path))| {
                                            div()
                                                .id(("quick-scan-chip", idx))
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1p5()
                                                .h(px(26.))
                                                .px_2p5()
                                                .rounded_full()
                                                .cursor_pointer()
                                                .bg(palette.bg_surface)
                                                .border_1()
                                                .border_color(palette.border_subtle)
                                                .text_xs()
                                                .text_color(palette.text_secondary)
                                                .hover(|s| {
                                                    s.bg(palette.bg_surface_hover)
                                                        .border_color(palette.accent_primary)
                                                        .text_color(palette.text_primary)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.start_folder_scan(path.clone(), cx);
                                                }))
                                                .child(
                                                    div()
                                                        .text_color(palette.accent_primary)
                                                        .text_size(px(11.))
                                                        .child("⌕"),
                                                )
                                                .child(label)
                                        },
                                    )),
                            ),
                    )
                }),
        )
}

fn render_bd_ready_pill(
    preflight: &BdPreflight,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let label = match preflight {
        BdPreflight::Ready { version, .. } => format!("bd v{version} detected"),
        _ => String::new(),
    };
    let done_style = palette.status_style("closed", None, false, false);

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .px_2p5()
        .rounded_full()
        .bg(done_style.pill_bg)
        .border_1()
        .border_color(done_style.pill_border)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(done_style.pill_text)
        .child(div().size(px(6.)).rounded_full().bg(palette.live_dot))
        .child(label)
}

fn render_bd_diagnostic_card(
    preflight: &BdPreflight,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let (title, description, command, is_missing) = match preflight {
        BdPreflight::NotFound { .. } => (
            "bd CLI not found".to_owned(),
            format!(
                "Beadboard requires bd v{}.{}.{}+ on your PATH or via a custom binary path.",
                MIN_BD_VERSION.0, MIN_BD_VERSION.1, MIN_BD_VERSION.2
            ),
            INSTALL_BD_COMMAND,
            true,
        ),
        BdPreflight::TooOld {
            path,
            version,
            min_required,
        } => (
            format!("bd v{version} is outdated"),
            format!(
                "Found at {}. Upgrade to v{}.{}.{}+ for full live events support.",
                abbreviate_home(path),
                min_required.0,
                min_required.1,
                min_required.2
            ),
            UPGRADE_BD_COMMAND,
            false,
        ),
        BdPreflight::Ready { .. } => (String::new(), String::new(), INSTALL_BD_COMMAND, false),
    };

    let accent = if is_missing {
        palette.error_accent
    } else {
        palette.warning_accent
    };
    let card_style = if is_missing {
        palette.status_style("needs_you", None, false, true)
    } else {
        palette.status_style("blocked", None, true, false)
    };
    let copy_cmd = command.to_owned();

    div()
        .flex()
        .flex_col()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .rounded(px(8.))
        .bg(card_style.pill_bg)
        .border_1()
        .border_color(accent.alpha(0.35))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().text_sm().text_color(accent).child("⚠"))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(title),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_secondary)
                .child(description),
        )
        // Copyable install / upgrade command row
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded(px(6.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_primary)
                        .child(format!("$ {command}")),
                )
                .child(
                    Button::new("welcome-copy-bd-cmd")
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(IconName::Copy)
                        .label("Copy")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_cmd.clone()));
                            this.push_toast(
                                ToastLevel::Info,
                                format!("Copied `{copy_cmd}` to clipboard"),
                                None,
                                cx,
                            );
                        })),
                ),
        )
        // Choose custom binary + Re-check actions
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Button::new("welcome-choose-bd-path")
                        .outline()
                        .xsmall()
                        .label("Choose bd binary…")
                        .on_click(cx.listener(|_, _, _, cx| {
                            prompt_choose_bd_binary(cx);
                        })),
                )
                .child(
                    Button::new("welcome-recheck-bd")
                        .ghost()
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label("Re-check")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.recheck_bd_preflight(cx);
                        })),
                ),
        )
}

/// Render slim recovery banners at the top of the center workspace (above the active view).
pub fn render_workspace_banners(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> Option<impl IntoElement + use<>> {
    let health_map = build_health_map(app);
    // Avoid duplicating the diagnostic card already displayed on the Welcome Canvas.
    let include_preflight = !app.config.projects.is_empty();
    let banners = collect_workspace_banners(
        &app.bd_preflight,
        &app.config.projects,
        &app.project_scope,
        &health_map,
        &app.dismissed_polling_banners,
        app.config.poll_interval_secs,
        include_preflight,
    );

    if banners.is_empty() {
        return None;
    }

    let rendered: Vec<_> = banners
        .into_iter()
        .enumerate()
        .map(|(idx, banner)| render_single_banner(idx, banner, palette, cx))
        .collect();

    Some(
        div()
            .id("workspace-recovery-banners")
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .children(rendered),
    )
}

fn render_single_banner(
    idx: usize,
    banner: WorkspaceBanner,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    match banner {
        WorkspaceBanner::BdMissing => {
            let style = palette.status_style("needs_you", None, false, true);
            div()
                .id(("banner-bd-missing", idx))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_h(px(32.))
                .px_3()
                .py_1()
                .bg(style.pill_bg)
                .border_b_1()
                .border_color(palette.error_accent.alpha(0.30))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .text_xs()
                        .child(div().flex_none().text_color(palette.error_accent).child("⚠"))
                        .child(
                            div()
                                .text_color(palette.text_primary)
                                .truncate()
                                .child("bd CLI not found — install with `brew install beads` or select its binary"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .child(
                            Button::new(("banner-bd-choose", idx))
                                .outline()
                                .xsmall()
                                .compact()
                                .label("Choose bd binary")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    prompt_choose_bd_binary(cx);
                                })),
                        )
                        .child(
                            Button::new(("banner-bd-recheck", idx))
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::RefreshCw)
                                .label("Re-check")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.recheck_bd_preflight(cx);
                                })),
                        ),
                )
                .into_any_element()
        }
        WorkspaceBanner::BdTooOld {
            version,
            min_required,
        } => {
            let style = palette.status_style("blocked", None, true, false);
            div()
                .id(("banner-bd-old", idx))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_h(px(32.))
                .px_3()
                .py_1()
                .bg(style.pill_bg)
                .border_b_1()
                .border_color(palette.warning_accent.alpha(0.35))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .text_xs()
                        .child(
                            div()
                                .flex_none()
                                .text_color(palette.warning_accent)
                                .child("⚠"),
                        )
                        .child(
                            div()
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(format!(
                                    "bd v{version} is outdated (requires v{}.{}.{}+)",
                                    min_required.0, min_required.1, min_required.2
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .child(
                            Button::new(("banner-bd-old-choose", idx))
                                .outline()
                                .xsmall()
                                .compact()
                                .label("Choose bd binary")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    prompt_choose_bd_binary(cx);
                                })),
                        )
                        .child(
                            Button::new(("banner-bd-old-recheck", idx))
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::RefreshCw)
                                .label("Re-check")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.recheck_bd_preflight(cx);
                                })),
                        ),
                )
                .into_any_element()
        }
        WorkspaceBanner::RepoError {
            project_id,
            project_name,
            message,
        } => {
            let style = palette.status_style("needs_you", None, false, true);
            let retry_id = project_id.clone();
            div()
                .id(("banner-repo-error", idx))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_h(px(32.))
                .px_3()
                .py_1()
                .bg(style.pill_bg)
                .border_b_1()
                .border_color(palette.error_accent.alpha(0.30))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .text_xs()
                        .child(
                            div()
                                .flex_none()
                                .text_color(palette.error_accent)
                                .child("⚠"),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .child(project_name),
                        )
                        .child(
                            div()
                                .text_color(palette.text_secondary)
                                .truncate()
                                .child(message),
                        ),
                )
                .child(
                    Button::new(("banner-repo-retry", idx))
                        .outline()
                        .xsmall()
                        .compact()
                        .icon(IconName::RefreshCw)
                        .label("Retry")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_project(retry_id.clone(), cx);
                        })),
                )
                .into_any_element()
        }
        WorkspaceBanner::EnableLivePolling {
            project_id,
            project_name,
            poll_interval_secs,
        } => {
            let enable_id = project_id.clone();
            let dismiss_id = project_id;
            div()
                .id(("banner-polling", idx))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_h(px(30.))
                .px_3()
                .py_1()
                .bg(palette.bg_sidebar)
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .text_xs()
                        .child(div().flex_none().text_color(palette.text_muted).child("○"))
                        .child(div().text_color(palette.text_secondary).truncate().child(format!(
                            "Polling every {poll_interval_secs}s — Enable real-time Live updates for {project_name}?"
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .child(
                            Button::new(("banner-enable-live", idx))
                                .primary()
                                .small()
                                .label("Enable Live Updates")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.enable_live_for_project(enable_id.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new(("banner-dismiss-live", idx))
                                .ghost()
                                .small()
                                .label("Dismiss")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dismiss_polling_banner(dismiss_id.clone(), cx);
                                })),
                        ),
                )
                .into_any_element()
        }
    }
}

/// Render the centered Discovery Checklist Modal overlay.
pub fn render_discovery_modal(
    modal: &DiscoveryModalState,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let selected_count = modal.selected_count();
    let total_count = modal.repos.len();
    let all_selected = modal.all_selected();
    let root_display = abbreviate_home(&modal.root);

    let add_label: SharedString = match selected_count {
        0 => "Add Projects".into(),
        1 => "Add 1 Project".into(),
        n => format!("Add {n} Projects").into(),
    };

    let rows: Vec<_> = modal
        .repos
        .iter()
        .enumerate()
        .map(|(idx, repo)| {
            let checked = modal.is_selected(&repo.path);
            let is_connected = modal.is_already_connected(&repo.path);
            let (dot_color, tint_bg) = palette.project_color(repo.suggested_color);
            let rel_path = modal.relative_display_path(&repo.path);
            let toggle_path = repo.path.clone();

            div()
                .id(("discovery-repo-row", idx))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(px(6.))
                .cursor_pointer()
                .bg(if checked {
                    palette.bg_selected.alpha(0.55)
                } else {
                    Hsla::transparent_black()
                })
                .border_1()
                .border_color(if checked {
                    palette.accent_primary.alpha(0.28)
                } else {
                    palette.border_subtle
                })
                .hover(|s| {
                    if checked {
                        s.border_color(palette.accent_primary.alpha(0.50))
                    } else {
                        s.bg(palette.bg_surface_hover)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ref mut modal) = this.discovery_modal {
                        modal.toggle_path(&toggle_path);
                        cx.notify();
                    }
                }))
                // Left: checkbox + color dot + name + relative path
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .size(px(16.))
                                .rounded(px(4.))
                                .bg(if checked {
                                    palette.accent_primary
                                } else {
                                    palette.bg_surface
                                })
                                .border_1()
                                .border_color(if checked {
                                    palette.accent_primary
                                } else {
                                    palette.border_strong
                                })
                                .text_size(px(10.))
                                .text_color(if palette.is_dark {
                                    palette.bg_canvas
                                } else {
                                    palette.bg_surface
                                })
                                .when(checked, |this| this.child("✓")),
                        )
                        .child(div().flex_none().size(px(8.)).rounded_full().bg(dot_color))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(palette.text_primary)
                                                .truncate()
                                                .child(repo.name.clone()),
                                        )
                                        .when(is_connected, |this| {
                                            this.child(
                                                div()
                                                    .flex_none()
                                                    .px_1p5()
                                                    .rounded(px(4.))
                                                    .bg(palette.bg_sidebar)
                                                    .border_1()
                                                    .border_color(palette.border_subtle)
                                                    .text_size(px(10.))
                                                    .text_color(palette.text_muted)
                                                    .child("Added"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .truncate()
                                        .child(rel_path),
                                ),
                        ),
                )
                // Right: detected prefix pill
                .when_some(repo.prefix.clone(), |this, prefix| {
                    this.child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(tint_bg)
                            .border_1()
                            .border_color(dot_color.alpha(0.30))
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(dot_color)
                            .child(prefix),
                    )
                })
        })
        .collect();

    div()
        .id("discovery-modal-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .bg(palette.bg_canvas.alpha(0.72))
        .on_click(cx.listener(|this, _, window, cx| {
            this.close_discovery_modal(window, cx);
        }))
        .capture_key_down(
            cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                if key == "enter" {
                    let has_selection = this
                        .discovery_modal
                        .as_ref()
                        .is_some_and(|m| m.selected_count() > 0);
                    if has_selection {
                        cx.stop_propagation();
                        this.commit_discovery_modal(window, cx);
                    }
                } else if key == "escape" {
                    cx.stop_propagation();
                    this.close_discovery_modal(window, cx);
                }
            }),
        )
        .child(
            div()
                .id("discovery-modal-card")
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(520.))
                .max_h(px(560.))
                .rounded(px(10.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_strong)
                .overflow_hidden()
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                }))
                // Modal Header
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .flex_none()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child(format!(
                                            "Discovered {total_count} Beads Repositories"
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .truncate()
                                        .child(root_display),
                                ),
                        )
                        .child(
                            Button::new("discovery-modal-close")
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::Close)
                                .tooltip("Cancel (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_discovery_modal(window, cx);
                                })),
                        ),
                )
                // Select all bar
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(palette.bg_sidebar)
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.))
                        .child(
                            div()
                                .text_color(palette.text_secondary)
                                .child(format!("{selected_count} of {total_count} selected")),
                        )
                        .child(
                            div()
                                .id("discovery-toggle-select-all")
                                .cursor_pointer()
                                .text_color(palette.accent_primary)
                                .hover(|s| s.text_color(palette.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ref mut modal) = this.discovery_modal {
                                        modal.toggle_select_all();
                                        cx.notify();
                                    }
                                }))
                                .child(if all_selected {
                                    "Deselect all"
                                } else {
                                    "Select all"
                                }),
                        ),
                )
                // Scrollable repo checklist
                .child(
                    div()
                        .id("discovery-modal-list")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .gap_1p5()
                        .children(rows),
                )
                // Footer actions
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .flex_none()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_sidebar)
                        .child(
                            Button::new("discovery-cancel")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_discovery_modal(window, cx);
                                })),
                        )
                        .child(
                            Button::new("discovery-confirm")
                                .primary()
                                .small()
                                .disabled(selected_count == 0)
                                .label(add_label)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_discovery_modal(window, cx);
                                })),
                        ),
                ),
        )
}

/// Open a native folder picker and trigger `BeadboardApp::start_folder_scan`.
pub fn prompt_scan_folder(cx: &mut Context<BeadboardApp>) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Select a folder to scan for Beads repositories".into()),
    });

    cx.spawn(async move |this, cx| match rx.await {
        Ok(Ok(Some(paths))) => {
            if let Some(root) = paths.into_iter().next() {
                let _ = this.update(cx, |app, cx| {
                    app.start_folder_scan(root, cx);
                });
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(err)) => {
            let _ = this.update(cx, |app, cx| {
                app.push_toast(
                    ToastLevel::Error,
                    format!("Could not open folder picker: {err}"),
                    None,
                    cx,
                );
            });
        }
        Err(_) => {}
    })
    .detach();
}

/// Open a native folder picker and add the selected `.beads/` repository.
pub fn prompt_add_single_repo(cx: &mut Context<BeadboardApp>) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Select a Beads repository".into()),
    });

    cx.spawn(async move |this, cx| match rx.await {
        Ok(Ok(Some(paths))) => {
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |app, cx| {
                    app.add_project_path(path, cx);
                });
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(err)) => {
            let _ = this.update(cx, |app, cx| {
                app.push_toast(
                    ToastLevel::Error,
                    format!("Could not open folder picker: {err}"),
                    None,
                    cx,
                );
            });
        }
        Err(_) => {}
    })
    .detach();
}

/// Open a native file picker to configure a custom `bd` executable override.
pub fn prompt_choose_bd_binary(cx: &mut Context<BeadboardApp>) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Select the bd CLI executable".into()),
    });

    cx.spawn(async move |this, cx| match rx.await {
        Ok(Ok(Some(paths))) => {
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |app, cx| {
                    app.set_custom_bd_path(path, cx);
                });
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(err)) => {
            let _ = this.update(cx, |app, cx| {
                app.push_toast(
                    ToastLevel::Error,
                    format!("Could not open file picker: {err}"),
                    None,
                    cx,
                );
            });
        }
        Err(_) => {}
    })
    .detach();
}

fn build_health_map(app: &BeadboardApp) -> HashMap<String, RepoHealth> {
    let mut map = HashMap::with_capacity(app.config.projects.len());
    for project in &app.config.projects {
        let health = if app.is_project_loading(&project.id) {
            RepoHealth::Syncing
        } else if let Some(state) = app.store.project(&project.id) {
            state.health.clone()
        } else {
            RepoHealth::Polling { reason: None }
        };
        map.insert(project.id.clone(), health);
    }
    map
}

fn abbreviate_home(path: &Path) -> String {
    if let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
        && let Ok(rel) = path.strip_prefix(&home)
    {
        let rel_str = rel.to_string_lossy();
        if rel_str.is_empty() {
            return "~".to_owned();
        }
        return format!("~/{rel_str}");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BdVersion, ProjectColor};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_repo(
        name: &str,
        path: &str,
        prefix: Option<&str>,
        color: ProjectColor,
    ) -> DiscoveredRepo {
        DiscoveredRepo {
            name: name.to_owned(),
            path: PathBuf::from(path),
            prefix: prefix.map(ToOwned::to_owned),
            suggested_color: color,
        }
    }

    fn make_project(id: &str, name: &str, enabled: bool) -> ProjectConfig {
        ProjectConfig {
            id: id.to_owned(),
            name: name.to_owned(),
            path: PathBuf::from(format!("/tmp/{id}")),
            color: ProjectColor::Indigo,
            pinned: false,
            enabled,
            prefix: None,
        }
    }

    fn ready_preflight() -> BdPreflight {
        BdPreflight::Ready {
            path: PathBuf::from("/opt/homebrew/bin/bd"),
            version: BdVersion {
                major: 1,
                minor: 4,
                patch: 2,
                raw: "bd version 1.4.2".to_owned(),
            },
        }
    }

    #[test]
    fn discovery_modal_defaults_all_checked_and_toggles() {
        let repos = vec![
            make_repo("alpha", "/root/alpha", Some("AL"), ProjectColor::Indigo),
            make_repo(
                "beta",
                "/root/group/beta",
                Some("BE"),
                ProjectColor::Emerald,
            ),
            make_repo("gamma", "/other/gamma", None, ProjectColor::Amber),
        ];

        let mut modal = DiscoveryModalState::new(PathBuf::from("/root"), repos);
        assert_eq!(modal.selected_count(), 3);
        assert!(modal.all_selected());
        assert_eq!(modal.selected_repos().len(), 3);

        // Relative paths inside root strip prefix; paths outside stay full.
        assert_eq!(
            modal.relative_display_path(Path::new("/root/alpha")),
            "alpha"
        );
        assert_eq!(
            modal.relative_display_path(Path::new("/root/group/beta")),
            "group/beta"
        );
        assert_eq!(
            modal.relative_display_path(Path::new("/other/gamma")),
            "/other/gamma"
        );

        // Toggle single item by index.
        assert_eq!(modal.toggle_index(1), Some(false));
        assert_eq!(modal.selected_count(), 2);
        assert!(!modal.all_selected());
        let names: Vec<String> = modal.selected_repos().into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["alpha", "gamma"]);

        // Re-check via path.
        assert!(modal.toggle_path(Path::new("/root/group/beta")));
        assert_eq!(modal.selected_count(), 3);
        assert!(modal.all_selected());

        // Toggle select all switches to none, then back to all.
        modal.toggle_select_all();
        assert_eq!(modal.selected_count(), 0);
        assert!(modal.selected_repos().is_empty());
        assert!(!modal.all_selected());

        modal.toggle_select_all();
        assert_eq!(modal.selected_count(), 3);
        assert!(modal.all_selected());

        // Invalid index is a no-op.
        assert_eq!(modal.toggle_index(99), None);
    }

    #[test]
    fn discovery_modal_marks_existing_repos_unchecked() {
        let repos = vec![
            make_repo("alpha", "/root/alpha", Some("AL"), ProjectColor::Indigo),
            make_repo("beta", "/root/beta", Some("BE"), ProjectColor::Emerald),
        ];
        let mut existing = HashSet::new();
        existing.insert(PathBuf::from("/root/alpha"));

        let modal =
            DiscoveryModalState::with_existing_paths(PathBuf::from("/root"), repos, &existing);
        assert!(modal.is_already_connected(Path::new("/root/alpha")));
        assert!(!modal.is_selected(Path::new("/root/alpha")));
        assert!(!modal.is_already_connected(Path::new("/root/beta")));
        assert!(modal.is_selected(Path::new("/root/beta")));
        assert_eq!(modal.selected_count(), 1);
    }

    #[test]
    fn polling_banner_hidden_when_dismissed_or_live() {
        let projects = vec![
            make_project("slam", "SLAM", true),
            make_project("bb", "Beadboard", true),
            make_project("off", "Disabled", false),
        ];

        let mut health = HashMap::new();
        health.insert("slam".to_owned(), RepoHealth::Polling { reason: None });
        health.insert("bb".to_owned(), RepoHealth::Live);
        health.insert("off".to_owned(), RepoHealth::Polling { reason: None });

        let dismissed = HashSet::new();
        let banners = collect_workspace_banners(
            &ready_preflight(),
            &projects,
            &ProjectScope::AllProjects,
            &health,
            &dismissed,
            15,
            true,
        );
        assert_eq!(
            banners,
            vec![WorkspaceBanner::EnableLivePolling {
                project_id: "slam".to_owned(),
                project_name: "SLAM".to_owned(),
                poll_interval_secs: 15,
            }]
        );

        // Dismissed polling banner is hidden.
        let mut dismissed = HashSet::new();
        dismissed.insert("slam".to_owned());
        let banners_after_dismiss = collect_workspace_banners(
            &ready_preflight(),
            &projects,
            &ProjectScope::AllProjects,
            &health,
            &dismissed,
            15,
            true,
        );
        assert!(banners_after_dismiss.is_empty());

        // Single-project scope on Live project yields no polling banner.
        let live_scope_banners = collect_workspace_banners(
            &ready_preflight(),
            &projects,
            &ProjectScope::SingleProject("bb".to_owned()),
            &health,
            &HashSet::new(),
            15,
            true,
        );
        assert!(live_scope_banners.is_empty());
    }

    #[test]
    fn error_and_preflight_banners_respect_scope_and_order() {
        let projects = vec![
            make_project("slam", "SLAM", true),
            make_project("bb", "Beadboard", true),
        ];
        let mut health = HashMap::new();
        health.insert(
            "slam".to_owned(),
            RepoHealth::Error("dolt lock timeout".to_owned()),
        );
        health.insert("bb".to_owned(), RepoHealth::Polling { reason: None });

        let missing = BdPreflight::NotFound {
            searched_paths: vec![],
        };
        let all_banners = collect_workspace_banners(
            &missing,
            &projects,
            &ProjectScope::AllProjects,
            &health,
            &HashSet::new(),
            20,
            true,
        );
        assert_eq!(
            all_banners,
            vec![
                WorkspaceBanner::BdMissing,
                WorkspaceBanner::RepoError {
                    project_id: "slam".to_owned(),
                    project_name: "SLAM".to_owned(),
                    message: "dolt lock timeout".to_owned(),
                },
                WorkspaceBanner::EnableLivePolling {
                    project_id: "bb".to_owned(),
                    project_name: "Beadboard".to_owned(),
                    poll_interval_secs: 20,
                },
            ]
        );

        // Single-project scope hides unrelated project's error banner and polling banner.
        let too_old = BdPreflight::TooOld {
            path: PathBuf::from("/usr/local/bin/bd"),
            version: BdVersion {
                major: 1,
                minor: 3,
                patch: 9,
                raw: "bd version 1.3.9".to_owned(),
            },
            min_required: (1, 4, 0),
        };
        let scoped = collect_workspace_banners(
            &too_old,
            &projects,
            &ProjectScope::SingleProject("bb".to_owned()),
            &health,
            &HashSet::new(),
            10,
            false,
        );
        assert_eq!(
            scoped,
            vec![WorkspaceBanner::EnableLivePolling {
                project_id: "bb".to_owned(),
                project_name: "Beadboard".to_owned(),
                poll_interval_secs: 10,
            }]
        );
    }

    #[test]
    fn quick_scan_dirs_returns_only_existing_directories() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!(
            "beadboard-onboarding-home-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(home.join("Personal")).unwrap();
        fs::create_dir_all(home.join("code")).unwrap();
        // Leave `Projects` missing.

        let dirs = existing_quick_scan_dirs_under(&home);
        let labels: Vec<&str> = dirs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, vec!["~/Personal", "~/code"]);

        let _ = fs::remove_dir_all(&home);
    }
}
