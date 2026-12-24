//! View 6: Knowledge read shell hosting Persistent Memories (`bd remember`/`recall`)
//! and the read-only Beads KV Store (`bd kv list`), with contextual Row 2 toolbar.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    App, ClipboardItem, Context, Entity, Focusable as _, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px, rgb,
};

use crate::beads::types::MemoryKey;
use crate::config::AppConfig;
use crate::store::ProjectScope;
use crate::store::knowledge::{
    BudgetLevel, KvRow, MemoryRow, ProjectMemoryGroup, compute_budget_status,
    filter_and_group_memories, filter_kv_entries, format_bytes, format_recall_cli,
    is_single_word_without_key, plain_text_preview, preview_auto_slug, projected_corpus_bytes,
    split_key_prefix, try_pretty_json,
};
use crate::ui::app_shell::{BeadboardApp, CHROME_ROW_2_HEIGHT};
use crate::ui::markdown::{parse_markdown_blocks, render_markdown_blocks};
use crate::ui::state::{ActivePane, ToastLevel};
use crate::ui::theme::BeadPalette;

const LIST_DEFAULT_WIDTH: f32 = 340.0;
const LIST_MIN_WIDTH: f32 = 260.0;
const LIST_MAX_WIDTH: f32 = 480.0;
const READER_HEADER_HEIGHT: f32 = 44.0;
const EDITORIAL_MAX_WIDTH: f32 = 760.0;
const STALE_THRESHOLD_SECS: i64 = 180;
const EXAMPLE_REMEMBER_CLI: &str =
    r#"bd remember "Serialize Dolt writes per repo" --key=dolt-locking"#;

/// Active sub-tab inside View 6 (`Memories` or read-only `KV Store`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KnowledgeTab {
    #[default]
    Memories,
    KvStore,
}

/// Whether the inline right-pane editor is creating a new memory or updating an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryEditorMode {
    Create {
        target_project_id: String,
    },
    Edit {
        key: MemoryKey,
        original_value: String,
    },
}

impl MemoryEditorMode {
    /// Target repository ID owning the memory being created or edited.
    pub fn target_project_id(&self) -> &str {
        match self {
            Self::Create { target_project_id } => target_project_id.as_str(),
            Self::Edit { key, .. } => key.project_id.as_str(),
        }
    }
}

/// Queued editor transition waiting on the unsaved-changes confirmation strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingEditorAction {
    Select(MemoryKey),
    Create(Option<String>),
    Edit(MemoryKey),
}

/// Live UI state for the inline Create/Edit memory editor in View 6's right pane.
pub struct MemoryEditorState {
    pub mode: MemoryEditorMode,
    pub key_input: Entity<InputState>,
    pub content_input: Entity<TextareaState>,
    pub submitting: bool,
    pub budget_exceeded_error: Option<(String, Option<String>)>,
    pub error: Option<String>,
    pub dirty_confirm_open: bool,
    pub pending_action_after_discard: Option<PendingEditorAction>,
    pub _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for MemoryEditorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryEditorState")
            .field("mode", &self.mode)
            .field("submitting", &self.submitting)
            .field("budget_exceeded_error", &self.budget_exceeded_error)
            .field("error", &self.error)
            .field("dirty_confirm_open", &self.dirty_confirm_open)
            .field(
                "pending_action_after_discard",
                &self.pending_action_after_discard,
            )
            .finish()
    }
}

impl MemoryEditorState {
    /// Returns `true` if either the editor key input or content textarea currently owns focus.
    pub fn has_focused_input(&self, window: &Window, cx: &App) -> bool {
        self.key_input.focus_handle(cx).is_focused(window)
            || self.content_input.focus_handle(cx).is_focused(window)
    }

    /// Returns `true` when the editor holds unsaved changes compared to its initial state.
    pub fn is_dirty(&self, cx: &App) -> bool {
        let key_value = self.key_input.read(cx).value();
        let content_value = self.content_input.read(cx).value();
        is_editor_dirty(&self.mode, key_value.as_ref(), content_value.as_ref())
    }
}

/// Pure dirty-state check for the inline memory editor.
pub fn is_editor_dirty(mode: &MemoryEditorMode, key_value: &str, content_value: &str) -> bool {
    match mode {
        MemoryEditorMode::Create { .. } => {
            !key_value.trim().is_empty() || !content_value.trim().is_empty()
        }
        MemoryEditorMode::Edit { original_value, .. } => content_value != original_value,
    }
}

/// Pure save-gating check for the inline memory editor.
pub fn can_save_memory(
    mode: &MemoryEditorMode,
    key_value: &str,
    content_value: &str,
    submitting: bool,
) -> bool {
    if submitting || content_value.trim().is_empty() {
        return false;
    }
    if matches!(mode, MemoryEditorMode::Create { .. })
        && is_single_word_without_key(key_value, content_value)
    {
        return false;
    }
    true
}

/// Resolve the effective memory key for preview, overwrite detection, and budget projection.
pub fn resolve_effective_editor_key(
    mode: &MemoryEditorMode,
    key_value: &str,
    content_value: &str,
) -> Option<String> {
    match mode {
        MemoryEditorMode::Edit { key, .. } => Some(key.key.clone()),
        MemoryEditorMode::Create { .. } => {
            let trimmed = key_value.trim();
            if !trimmed.is_empty() {
                Some(trimmed.to_owned())
            } else {
                preview_auto_slug(content_value)
            }
        }
    }
}

/// Resolve the target project ID for creating a new memory.
///
/// Priority: explicit group click → selected memory's repo → active single project → first enabled repo.
pub fn resolve_remember_target_project(
    preferred_project_id: Option<&str>,
    selected_memory: Option<&MemoryKey>,
    scope: &ProjectScope,
    config: &AppConfig,
) -> Option<String> {
    if let Some(id) = preferred_project_id
        && config.project_by_id(id).is_some_and(|p| p.enabled)
    {
        return Some(id.to_owned());
    }
    if let Some(sel) = selected_memory
        && config
            .project_by_id(&sel.project_id)
            .is_some_and(|p| p.enabled)
    {
        return Some(sel.project_id.clone());
    }
    if let ProjectScope::SingleProject(id) = scope
        && config.project_by_id(id).is_some_and(|p| p.enabled)
    {
        return Some(id.clone());
    }
    config
        .projects
        .iter()
        .find(|p| p.enabled)
        .map(|p| p.id.clone())
}

/// Select the adjacent memory after deleting `target` (preferring next, else previous).
pub fn adjacent_memory_key(rows: &[MemoryRow], target: &MemoryKey) -> Option<MemoryKey> {
    let idx = rows.iter().position(|r| &r.key == target)?;
    if idx + 1 < rows.len() {
        Some(rows[idx + 1].key.clone())
    } else if idx > 0 {
        Some(rows[idx - 1].key.clone())
    } else {
        None
    }
}

/// Compute the next selected index for clamped `j`/`k` (`↓`/`↑`) list navigation.
pub fn move_selection_index(len: usize, current: Option<usize>, next: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let idx = current.unwrap_or(0);
    if next {
        Some((idx + 1).min(len - 1))
    } else {
        Some(idx.saturating_sub(1))
    }
}

/// Flatten memory rows currently visible in the left list (skipping collapsed groups in grouped mode).
pub fn visible_memory_rows(
    groups: &[ProjectMemoryGroup],
    collapsed_groups: &HashSet<String>,
    use_grouped: bool,
) -> Vec<MemoryRow> {
    let mut rows = Vec::new();
    for group in groups {
        if use_grouped && collapsed_groups.contains(&group.project_id) {
            continue;
        }
        rows.extend(group.items.iter().cloned());
    }
    rows
}

/// Map `target` to its exact child index inside `#knowledge-memories-list` for `scroll_to_item`.
pub fn memory_list_child_index(
    groups: &[ProjectMemoryGroup],
    collapsed_groups: &HashSet<String>,
    use_grouped: bool,
    target: &MemoryKey,
) -> Option<usize> {
    let mut child_idx = 0usize;
    for group in groups {
        if use_grouped {
            child_idx += 1; // group header row
            if collapsed_groups.contains(&group.project_id) {
                continue;
            }
        }
        for row in &group.items {
            if &row.key == target {
                return Some(child_idx);
            }
            child_idx += 1;
        }
    }
    None
}

/// Interactive UI state for View 6 (`Knowledge`).
#[derive(Debug)]
pub struct KnowledgeViewState {
    pub active_tab: KnowledgeTab,
    pub grouped_all_projects: bool,
    pub collapsed_groups: HashSet<String>,
    pub selected_memory: Option<MemoryKey>,
    pub selected_kv: Option<(String, String)>,
    pub show_raw_markdown: bool,
    pub show_raw_kv: bool,
    pub search_query: String,
    pub list_scroll_handle: ScrollHandle,
    pub editor: Option<MemoryEditorState>,
    pub pending_forget: Option<MemoryKey>,
    /// Last forgotten memory tuple `(project_id, key, value)` for 1-click Undo toast restore.
    pub last_forgotten: Option<(String, String, String)>,
}

impl Default for KnowledgeViewState {
    fn default() -> Self {
        Self {
            active_tab: KnowledgeTab::Memories,
            grouped_all_projects: true,
            collapsed_groups: HashSet::new(),
            selected_memory: None,
            selected_kv: None,
            show_raw_markdown: false,
            show_raw_kv: false,
            search_query: String::new(),
            list_scroll_handle: ScrollHandle::new(),
            editor: None,
            pending_forget: None,
            last_forgotten: None,
        }
    }
}

impl KnowledgeViewState {
    /// Returns whether All Projects mode renders collapsible per-project groups.
    pub fn is_grouped(&self) -> bool {
        self.grouped_all_projects
    }

    /// Returns `true` if any active inline memory editor input currently owns focus.
    pub fn has_focused_input(&self, window: &Window, cx: &App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|ed| ed.has_focused_input(window, cx))
    }

    /// Resolve the active memory selection against the currently visible items,
    /// falling back to the first matching row when empty or stale.
    pub fn effective_selected_memory<'a>(&self, rows: &'a [MemoryRow]) -> Option<&'a MemoryRow> {
        if let Some(ref sel) = self.selected_memory
            && let Some(found) = rows.iter().find(|r| &r.key == sel)
        {
            return Some(found);
        }
        rows.first()
    }

    /// Resolve the active KV selection against the currently visible items,
    /// falling back to the first matching row when empty or stale.
    pub fn effective_selected_kv<'a>(&self, rows: &'a [KvRow]) -> Option<&'a KvRow> {
        if let Some((ref pid, ref k)) = self.selected_kv
            && let Some(found) = rows
                .iter()
                .find(|r| &r.project_id == pid && &r.entry.key == k)
        {
            return Some(found);
        }
        rows.first()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FreshnessKind {
    Syncing,
    Error,
    NeverSynced,
    Fresh,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FreshnessSummary {
    kind: FreshnessKind,
    glyph: &'static str,
    label: String,
    can_refresh: bool,
}

/// Format an integer with ASCII comma thousands separators (`4210` -> `"4,210"`).
pub fn format_count_with_commas(value: usize) -> String {
    let digits = value.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format a relative sync age cleanly for honest freshness readouts (`12s ago`, `5m ago`, `2h ago`).
pub fn format_sync_age(synced_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = now.signed_duration_since(synced_at).num_seconds().max(0);
    if secs < 5 {
        "just now".to_owned()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

fn enabled_project_ids_in_scope(app: &BeadboardApp) -> Vec<String> {
    match &app.project_scope {
        ProjectScope::AllProjects => app
            .config
            .projects
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.id.clone())
            .collect(),
        ProjectScope::SingleProject(id) => app
            .config
            .project_by_id(id)
            .filter(|p| p.enabled)
            .map(|p| vec![p.id.clone()])
            .unwrap_or_default(),
    }
}

fn scoped_counts_and_bytes(app: &BeadboardApp) -> (usize, usize, usize, usize, Option<usize>) {
    match &app.project_scope {
        ProjectScope::AllProjects => {
            let mem_count = app.store.total_memory_count();
            let kv_count = app.store.total_kv_count();
            let total_bytes: usize = app
                .store
                .projects()
                .keys()
                .map(|id| app.store.project_corpus_bytes(id))
                .sum();
            let kv_bytes: usize = app
                .store
                .projects()
                .values()
                .flat_map(|s| s.kv_entries.values())
                .map(|e| e.key.len().saturating_add(e.value.len()))
                .sum();
            (mem_count, kv_count, total_bytes, kv_bytes, None)
        }
        ProjectScope::SingleProject(id) => {
            let mem_count = app.store.memory_count(id);
            let kv_count = app.store.kv_count(id);
            let total_bytes = app.store.project_corpus_bytes(id);
            let kv_bytes: usize = app
                .store
                .project(id)
                .map(|s| {
                    s.kv_entries
                        .values()
                        .map(|e| e.key.len().saturating_add(e.value.len()))
                        .sum()
                })
                .unwrap_or(0);
            let budget = app.store.project(id).and_then(|s| s.memory_budget_chars);
            (mem_count, kv_count, total_bytes, kv_bytes, budget)
        }
    }
}

fn compute_freshness_summary(app: &BeadboardApp, now: DateTime<Utc>) -> FreshnessSummary {
    let ids = enabled_project_ids_in_scope(app);
    if ids.is_empty() {
        return FreshnessSummary {
            kind: FreshnessKind::NeverSynced,
            glyph: "○",
            label: "No repos".to_owned(),
            can_refresh: false,
        };
    }

    let any_loading = ids
        .iter()
        .any(|id| app.memories_loading.contains(id) || app.is_project_loading(id));
    if any_loading {
        return FreshnessSummary {
            kind: FreshnessKind::Syncing,
            glyph: "◐",
            label: "Syncing…".to_owned(),
            can_refresh: false,
        };
    }

    let any_error = ids.iter().any(|id| {
        app.store
            .project(id)
            .is_some_and(|s| s.memories_error.is_some())
    });
    if any_error {
        return FreshnessSummary {
            kind: FreshnessKind::Error,
            glyph: "⚠",
            label: "Sync error".to_owned(),
            can_refresh: true,
        };
    }

    let mut oldest_sync: Option<DateTime<Utc>> = None;
    for id in &ids {
        let Some(ts) = app.store.project(id).and_then(|s| s.memories_synced_at) else {
            return FreshnessSummary {
                kind: FreshnessKind::NeverSynced,
                glyph: "○",
                label: "Not synced".to_owned(),
                can_refresh: true,
            };
        };
        oldest_sync = Some(match oldest_sync {
            Some(prev) => prev.min(ts),
            None => ts,
        });
    }

    let Some(synced_at) = oldest_sync else {
        return FreshnessSummary {
            kind: FreshnessKind::NeverSynced,
            glyph: "○",
            label: "Not synced".to_owned(),
            can_refresh: true,
        };
    };

    let age_secs = now.signed_duration_since(synced_at).num_seconds().max(0);
    let age_text = format_sync_age(synced_at, now);
    if age_secs >= STALE_THRESHOLD_SECS {
        FreshnessSummary {
            kind: FreshnessKind::Stale,
            glyph: "⚠",
            label: format!("Synced {age_text}"),
            can_refresh: true,
        }
    } else {
        FreshnessSummary {
            kind: FreshnessKind::Fresh,
            glyph: "○",
            label: format!("Synced {age_text}"),
            can_refresh: true,
        }
    }
}

/// Render the contextual Row 2 toolbar for View 6 (`Knowledge`), replacing the issue filter row in-place.
pub fn render_knowledge_toolbar(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let (mem_count, kv_count, total_bytes, kv_bytes, single_budget) = scoped_counts_and_bytes(app);
    let active_tab = app.knowledge_state.active_tab;
    let enabled_repo_count = app.config.projects.iter().filter(|p| p.enabled).count();
    let show_group_toggle =
        matches!(app.project_scope, ProjectScope::AllProjects) && enabled_repo_count >= 2;
    let is_grouped = app.knowledge_state.is_grouped();

    let (corpus_text, corpus_color) = if active_tab == KnowledgeTab::KvStore {
        let noun = if kv_count == 1 {
            "KV entry"
        } else {
            "KV entries"
        };
        (
            format!("{kv_count} {noun} · {}", format_bytes(kv_bytes)),
            palette.text_muted,
        )
    } else {
        let budget_status = compute_budget_status(total_bytes, single_budget);
        match budget_status {
            Some(status) => {
                let color = match status.level {
                    BudgetLevel::Ok => palette.text_muted,
                    BudgetLevel::Warning => palette.warning_accent,
                    BudgetLevel::Exceeded => palette.error_accent,
                };
                (
                    format!(
                        "{} / {} chars ({}%)",
                        format_count_with_commas(status.used_bytes),
                        format_count_with_commas(status.limit_bytes),
                        status.percent
                    ),
                    color,
                )
            }
            None => {
                let noun = if mem_count == 1 { "memory" } else { "memories" };
                (
                    format!("{mem_count} {noun} · {}", format_bytes(total_bytes)),
                    palette.text_muted,
                )
            }
        }
    };

    let freshness = compute_freshness_summary(app, Utc::now());
    let freshness_color = match freshness.kind {
        FreshnessKind::Syncing => palette.accent_primary,
        FreshnessKind::Error => palette.error_accent,
        FreshnessKind::Stale => palette.warning_accent,
        FreshnessKind::Fresh | FreshnessKind::NeverSynced => palette.text_muted,
    };
    let refresh_ids = enabled_project_ids_in_scope(app);
    let can_refresh = freshness.can_refresh && !refresh_ids.is_empty();

    div()
        .id("knowledge-toolbar-row")
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .h(px(CHROME_ROW_2_HEIGHT))
        .px_2()
        .gap_2()
        .bg(palette.bg_canvas)
        .border_b_1()
        .border_color(palette.border_subtle)
        // Left: Memories/KV sub-tabs, search input, Grouped|Flat toggle
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .flex_none()
                        .p(px(2.))
                        .rounded(px(6.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .child(render_sub_tab(
                            "knowledge-subtab-memories",
                            "Memories",
                            mem_count,
                            active_tab == KnowledgeTab::Memories,
                            &mono_font,
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.knowledge_state.active_tab = KnowledgeTab::Memories;
                                this.knowledge_state.pending_forget = None;
                                cx.notify();
                            }),
                        ))
                        .child(render_sub_tab(
                            "knowledge-subtab-kv",
                            "KV Store",
                            kv_count,
                            active_tab == KnowledgeTab::KvStore,
                            &mono_font,
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.knowledge_state.active_tab = KnowledgeTab::KvStore;
                                this.knowledge_state.pending_forget = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div().w(px(220.)).flex_none().child(
                        Input::new(&app.knowledge_search_input)
                            .small()
                            .prefix(IconName::Search)
                            .cleanable(true),
                    ),
                )
                .when(
                    show_group_toggle && active_tab == KnowledgeTab::Memories,
                    |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_0p5()
                                .flex_none()
                                .p(px(2.))
                                .rounded(px(6.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .child(render_mode_chip(
                                    "knowledge-mode-grouped",
                                    "Grouped",
                                    is_grouped,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.knowledge_state.grouped_all_projects = true;
                                        cx.notify();
                                    }),
                                ))
                                .child(render_mode_chip(
                                    "knowledge-mode-flat",
                                    "Flat",
                                    !is_grouped,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.knowledge_state.grouped_all_projects = false;
                                        cx.notify();
                                    }),
                                )),
                        )
                    },
                ),
        )
        // Right: corpus size/budget readout + honest freshness indicator
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .gap_2()
                .text_size(px(12.5))
                .child(
                    div()
                        .font_family(mono_font)
                        .text_size(px(12.))
                        .text_color(corpus_color)
                        .child(corpus_text),
                )
                .child(div().text_color(palette.text_disabled).child("·"))
                .child(
                    div()
                        .id("knowledge-freshness-refresh")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .text_color(freshness_color)
                        .when(can_refresh, |this| {
                            this.cursor_pointer()
                                .hover(|s| s.text_color(palette.accent_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    for id in &refresh_ids {
                                        this.refresh_project_memories(id.clone(), cx);
                                    }
                                }))
                        })
                        .child(freshness.glyph)
                        .child(freshness.label)
                        .when(can_refresh, |this| {
                            this.child(div().text_color(palette.text_disabled).child("·"))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_secondary)
                                        .child("Refresh"),
                                )
                        }),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_sub_tab<F>(
    id: &'static str,
    label: &'static str,
    count: usize,
    active: bool,
    mono_font: &SharedString,
    palette: &BeadPalette,
    on_click: F,
) -> impl IntoElement + use<F>
where
    F: Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
{
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .px_2()
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            palette.bg_surface
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if active {
            palette.border_subtle
        } else {
            Hsla::transparent_black()
        })
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .hover(|s| {
            if active {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(on_click)
        .child(label)
        .child(
            div()
                .px_1()
                .rounded(px(4.))
                .bg(if active {
                    palette.bg_sidebar
                } else {
                    Hsla::transparent_black()
                })
                .font_family(mono_font.clone())
                .text_size(px(11.))
                .text_color(if active {
                    palette.text_secondary
                } else {
                    palette.text_muted
                })
                .child(count.to_string()),
        )
}

fn render_mode_chip<F>(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: &BeadPalette,
    on_click: F,
) -> impl IntoElement + use<F>
where
    F: Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
{
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .h(px(24.))
        .px_2()
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            palette.bg_surface
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if active {
            palette.border_subtle
        } else {
            Hsla::transparent_black()
        })
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .hover(|s| {
            if active {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(on_click)
        .child(label)
}

/// Render View 6 (`Knowledge`): 2-column resizable Master-Detail reader for Memories and KV Store.
pub fn render_knowledge_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let query = app.knowledge_state.search_query.trim().to_owned();
    let (total_memories, total_kv, _, _, _) = scoped_counts_and_bytes(app);

    match app.knowledge_state.active_tab {
        KnowledgeTab::Memories => {
            let editor_open = app.knowledge_state.editor.is_some();
            if total_memories == 0 && query.is_empty() {
                if editor_open {
                    return render_memory_editor_pane(app, &mono_font, palette, cx)
                        .into_any_element();
                }
                return render_empty_memories_state(&mono_font, palette, cx).into_any_element();
            }

            let groups = filter_and_group_memories(&app.store, &app.project_scope, &query);
            let flat_rows: Vec<MemoryRow> = groups
                .iter()
                .flat_map(|g| g.items.iter().cloned())
                .collect();

            if flat_rows.is_empty() {
                if editor_open {
                    return render_memory_editor_pane(app, &mono_font, palette, cx)
                        .into_any_element();
                }
                return render_no_search_matches_state("memories", &query, &mono_font, palette, cx)
                    .into_any_element();
            }

            let selected_row = app.knowledge_state.effective_selected_memory(&flat_rows);
            let selected_key = selected_row.map(|r| r.key.clone());
            let enabled_repo_count = app.config.projects.iter().filter(|p| p.enabled).count();
            let is_all_projects = matches!(app.project_scope, ProjectScope::AllProjects);
            let use_grouped =
                is_all_projects && enabled_repo_count >= 2 && app.knowledge_state.is_grouped();

            let left_pane = render_memories_list_pane(
                app,
                &groups,
                &flat_rows,
                selected_key.as_ref(),
                use_grouped,
                is_all_projects,
                &mono_font,
                palette,
                cx,
            );
            let right_pane = if editor_open {
                render_memory_editor_pane(app, &mono_font, palette, cx).into_any_element()
            } else {
                render_memory_reader_pane(
                    app,
                    selected_row,
                    is_all_projects,
                    &query,
                    &mono_font,
                    palette,
                    cx,
                )
                .into_any_element()
            };

            h_resizable("knowledge-split-panes")
                .child(
                    resizable_panel()
                        .size(px(LIST_DEFAULT_WIDTH))
                        .size_range(px(LIST_MIN_WIDTH)..px(LIST_MAX_WIDTH))
                        .fixed()
                        .child(left_pane),
                )
                .child(resizable_panel().child(right_pane))
                .into_any_element()
        }
        KnowledgeTab::KvStore => {
            if total_kv == 0 && query.is_empty() {
                return render_empty_kv_state(palette).into_any_element();
            }

            let kv_rows = filter_kv_entries(&app.store, &app.project_scope, &query);
            if kv_rows.is_empty() {
                return render_no_search_matches_state(
                    "KV entries",
                    &query,
                    &mono_font,
                    palette,
                    cx,
                )
                .into_any_element();
            }

            let selected_row = app.knowledge_state.effective_selected_kv(&kv_rows);
            let selected_id = selected_row.map(|r| (r.project_id.clone(), r.entry.key.clone()));
            let is_all_projects = matches!(app.project_scope, ProjectScope::AllProjects);

            let left_pane = render_kv_list_pane(
                app,
                &kv_rows,
                selected_id.as_ref(),
                is_all_projects,
                &mono_font,
                palette,
                cx,
            );
            let right_pane =
                render_kv_reader_pane(app, selected_row, is_all_projects, &mono_font, palette, cx);

            h_resizable("knowledge-split-panes")
                .child(
                    resizable_panel()
                        .size(px(LIST_DEFAULT_WIDTH))
                        .size_range(px(LIST_MIN_WIDTH)..px(LIST_MAX_WIDTH))
                        .fixed()
                        .child(left_pane),
                )
                .child(resizable_panel().child(right_pane))
                .into_any_element()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_memories_list_pane(
    app: &BeadboardApp,
    groups: &[ProjectMemoryGroup],
    flat_rows: &[MemoryRow],
    selected_key: Option<&MemoryKey>,
    use_grouped: bool,
    is_all_projects: bool,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut list = div()
        .id("knowledge-memories-list")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&app.knowledge_state.list_scroll_handle)
        .bg(palette.bg_canvas)
        .border_r_1()
        .border_color(palette.border_subtle);

    if use_grouped {
        let mut row_idx = 0usize;
        for (group_idx, group) in groups.iter().enumerate() {
            let collapsed = app
                .knowledge_state
                .collapsed_groups
                .contains(&group.project_id);
            let project_dot = palette.project_color(group.project_color).0;
            let project_id_toggle = group.project_id.clone();
            let project_id_plus = group.project_id.clone();
            let budget_status = compute_budget_status(group.corpus_bytes, group.budget_chars);
            let summary_text = format!(
                "{} · {}",
                group.items.len(),
                format_bytes(group.corpus_bytes)
            );
            let (badge_bg, badge_border, badge_text) = match budget_status {
                Some(b) if b.level == BudgetLevel::Exceeded => (
                    palette.error_accent.alpha(0.14),
                    palette.error_accent.alpha(0.45),
                    palette.error_accent,
                ),
                Some(b) if b.level == BudgetLevel::Warning => (
                    palette.warning_accent.alpha(0.14),
                    palette.warning_accent.alpha(0.45),
                    palette.warning_accent,
                ),
                _ => (
                    Hsla::transparent_black(),
                    Hsla::transparent_black(),
                    palette.text_muted,
                ),
            };
            let show_budget_pill = matches!(
                budget_status.map(|b| b.level),
                Some(BudgetLevel::Warning | BudgetLevel::Exceeded)
            );
            let chevron_icon = if collapsed {
                AssetIconName::ChevronRight
            } else {
                AssetIconName::ChevronDown
            };

            let group_name = SharedString::from(format!("kg-hdr-{group_idx}"));

            list = list.child(
                div()
                    .id(("knowledge-group-header", group_idx))
                    .group(group_name.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .h(px(30.))
                    .px_2p5()
                    .gap_1p5()
                    .bg(palette.bg_sidebar)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.bg_surface_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this
                            .knowledge_state
                            .collapsed_groups
                            .remove(&project_id_toggle)
                        {
                            this.knowledge_state
                                .collapsed_groups
                                .insert(project_id_toggle.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                Icon::new(chevron_icon)
                                    .size(px(13.))
                                    .text_color(palette.text_muted),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(project_dot),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .child(group.project_name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .gap_1()
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.))
                                    .text_color(badge_text)
                                    .when(show_budget_pill, |this| {
                                        this.px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(badge_bg)
                                            .border_1()
                                            .border_color(badge_border)
                                    })
                                    .child(if show_budget_pill {
                                        format!(
                                            "{} ({}%)",
                                            summary_text,
                                            budget_status.map_or(0, |b| b.percent)
                                        )
                                    } else {
                                        summary_text
                                    }),
                            )
                            .child(
                                div()
                                    .id(("knowledge-group-add", group_idx))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(20.))
                                    .rounded(px(4.))
                                    .opacity(0.)
                                    .group_hover(group_name, |s| s.opacity(1.))
                                    .hover(|s| s.bg(palette.bg_surface))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_memory_create(
                                            Some(project_id_plus.clone()),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        Icon::new(IconName::Plus)
                                            .size(px(12.))
                                            .text_color(palette.text_secondary),
                                    ),
                            ),
                    ),
            );

            if !collapsed {
                for row in &group.items {
                    let is_selected = selected_key == Some(&row.key);
                    list = list.child(render_memory_row(
                        row_idx,
                        row,
                        is_selected,
                        false,
                        mono_font,
                        palette,
                        cx,
                    ));
                    row_idx += 1;
                }
            }
        }
    } else {
        for (row_idx, row) in flat_rows.iter().enumerate() {
            let is_selected = selected_key == Some(&row.key);
            list = list.child(render_memory_row(
                row_idx,
                row,
                is_selected,
                is_all_projects,
                mono_font,
                palette,
                cx,
            ));
        }
    }

    list
}

fn render_memory_row(
    row_idx: usize,
    row: &MemoryRow,
    is_selected: bool,
    show_project_badge: bool,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let key_for_click = row.key.clone();
    let (prefix_opt, leaf) = split_key_prefix(&row.entry.key);
    let prefix_owned = prefix_opt.map(ToOwned::to_owned);
    let leaf_owned = leaf.to_owned();
    let size_text = format_bytes(row.entry.corpus_bytes());
    let preview = plain_text_preview(&row.entry.value, 140);
    let preview_text = if preview.is_empty() {
        "(empty)".to_owned()
    } else {
        preview
    };
    let project_dot = palette.project_color(row.project_color).0;
    let project_name = row.project_name.clone();

    div()
        .id(("knowledge-memory-row", row_idx))
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .min_h(px(56.))
        .px_3()
        .py_2()
        .gap_1()
        .border_b_1()
        .border_color(palette.border_subtle)
        .bg(if is_selected {
            palette.bg_selected
        } else {
            palette.bg_canvas
        })
        .cursor_pointer()
        .hover(|s| {
            if is_selected {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.select_memory_row(key_for_click.clone(), window, cx);
        }))
        .when(is_selected, |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(2.))
                    .bg(palette.accent_primary),
            )
        })
        // Line 1: optional project dot/prefix + prefix-styled monospace key + right-aligned byte size
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .flex_1()
                        .when(show_project_badge, |this| {
                            this.child(
                                div()
                                    .flex_none()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(project_dot),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.))
                                    .text_color(palette.text_muted)
                                    .child(format!("{project_name}/")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font.clone())
                                .text_size(px(12.5))
                                .when_some(prefix_owned, |this, prefix| {
                                    this.child(div().text_color(palette.text_muted).child(prefix))
                                })
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(leaf_owned),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .child(size_text),
                ),
        )
        // Line 2: 2-line plain-text preview
        .child(
            div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(12.))
                .line_height(px(16.5))
                .text_color(palette.text_secondary)
                .line_clamp(2)
                .child(preview_text),
        )
}

fn render_memory_reader_pane(
    app: &BeadboardApp,
    selected: Option<&MemoryRow>,
    is_all_projects: bool,
    find_query: &str,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let Some(row) = selected else {
        return div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .bg(palette.bg_canvas)
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(palette.text_muted)
                    .child("Select a memory to read its contents"),
            )
            .into_any_element();
    };

    let (prefix_opt, leaf) = split_key_prefix(&row.entry.key);
    let prefix_owned = prefix_opt.map(ToOwned::to_owned);
    let leaf_owned = leaf.to_owned();
    let project_dot = palette.project_color(row.project_color).0;
    let project_name = row.project_name.clone();
    let value_for_copy = row.entry.value.clone();
    let key_for_toast = row.entry.key.clone();
    let key_for_edit = row.key.clone();
    let key_for_forget = row.key.clone();
    let key_for_confirm_forget = row.key.clone();
    let is_pending_forget = app
        .knowledge_state
        .pending_forget
        .as_ref()
        .is_some_and(|pending| pending == &row.key);
    let cli_cmd = format_recall_cli(&row.entry.key);
    let bytes_label = format!(
        "{} chars · {}",
        format_count_with_commas(row.entry.value.chars().count()),
        format_bytes(row.entry.corpus_bytes())
    );
    let show_raw = app.knowledge_state.show_raw_markdown;

    let body_content = if row.entry.value.trim().is_empty() {
        div()
            .text_size(px(13.))
            .text_color(palette.text_muted)
            .child("(empty memory value)")
            .into_any_element()
    } else if show_raw {
        div()
            .id("memory-reader-raw")
            .w_full()
            .p_4()
            .rounded(px(6.))
            .bg(palette.bg_sidebar)
            .border_1()
            .border_color(palette.border_subtle)
            .font_family(mono_font.clone())
            .text_size(px(12.5))
            .line_height(px(19.))
            .text_color(palette.text_primary)
            .child(row.entry.value.clone())
            .into_any_element()
    } else {
        let blocks = parse_markdown_blocks(&row.entry.value);
        render_markdown_blocks("mem-reader-md", &blocks, find_query, mono_font, palette)
            .into_any_element()
    };

    div()
        .id("knowledge-memory-reader")
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .bg(palette.bg_canvas)
        // Sticky 44px reader header
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_none()
                .gap_2()
                .h(px(READER_HEADER_HEIGHT))
                .px_4()
                .bg(palette.bg_surface)
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .when(is_all_projects, |this| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .flex_none()
                                    .gap_1p5()
                                    .h(px(22.))
                                    .px_2()
                                    .rounded(px(5.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(11.5))
                                    .text_color(palette.text_secondary)
                                    .child(div().size(px(6.)).rounded_full().bg(project_dot))
                                    .child(project_name),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font.clone())
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .when_some(prefix_owned, |this, prefix| {
                                    this.child(div().text_color(palette.text_muted).child(prefix))
                                })
                                .child(div().text_color(palette.text_primary).child(leaf_owned)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(mono_font.clone())
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(bytes_label),
                        ),
                )
                .child(if is_pending_forget {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.error_accent)
                                .child("Forget this memory?"),
                        )
                        .child(
                            div()
                                .id("memory-confirm-forget-btn")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .h(px(26.))
                                .px_2p5()
                                .rounded(px(6.))
                                .bg(rgb(0xDC2626))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_forget_memory(
                                        key_for_confirm_forget.clone(),
                                        window,
                                        cx,
                                    );
                                }))
                                .child("Confirm Forget"),
                        )
                        .child(
                            Button::new("memory-cancel-forget-btn")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .tooltip("Cancel (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.knowledge_state.pending_forget = None;
                                    this.focus_handle.focus(window, cx);
                                    this.sync_text_input_focused(window, cx);
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_0p5()
                                .p(px(2.))
                                .rounded(px(6.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .child(render_mode_chip(
                                    "memory-view-rendered",
                                    "Rendered",
                                    !show_raw,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.knowledge_state.show_raw_markdown = false;
                                        cx.notify();
                                    }),
                                ))
                                .child(render_mode_chip(
                                    "memory-view-raw",
                                    "Raw",
                                    show_raw,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.knowledge_state.show_raw_markdown = true;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(
                            Button::new("memory-copy-btn")
                                .outline()
                                .small()
                                .icon(IconName::Copy)
                                .label("Copy")
                                .tooltip("Copy raw memory value")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        value_for_copy.clone(),
                                    ));
                                    this.push_toast(
                                        ToastLevel::Success,
                                        format!("Copied memory {key_for_toast}"),
                                        None,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("memory-copy-cli-btn")
                                .outline()
                                .small()
                                .icon(AssetIconName::Terminal)
                                .label("Copy CLI")
                                .tooltip("Copy `bd recall` command")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        cli_cmd.clone(),
                                    ));
                                    this.push_toast(
                                        ToastLevel::Success,
                                        "Copied `bd recall` command",
                                        None,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("memory-edit-btn")
                                .outline()
                                .small()
                                .icon(AssetIconName::Pencil)
                                .label("Edit")
                                .tooltip("Edit Memory (e)")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_memory_edit(key_for_edit.clone(), window, cx);
                                })),
                        )
                        .child(
                            Button::new("memory-forget-btn")
                                .ghost()
                                .small()
                                .icon(AssetIconName::Trash)
                                .label("Forget")
                                .tooltip("Forget this memory")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.knowledge_state.pending_forget =
                                        Some(key_for_forget.clone());
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                }),
        )
        // Scrollable editorial body
        .child(
            div()
                .id("knowledge-memory-reader-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(28.))
                .py(px(20.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(EDITORIAL_MAX_WIDTH))
                        .child(body_content),
                ),
        )
        .into_any_element()
}

fn render_memory_editor_pane(
    app: &BeadboardApp,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let Some(editor) = app.knowledge_state.editor.as_ref() else {
        return div().into_any_element();
    };

    let mode = editor.mode.clone();
    let is_create = matches!(mode, MemoryEditorMode::Create { .. });
    let target_project_id = mode.target_project_id().to_owned();
    let key_value = editor.key_input.read(cx).value().to_string();
    let content_value = editor.content_input.read(cx).value().to_string();
    let submitting = editor.submitting;
    let budget_exceeded = editor.budget_exceeded_error.clone();
    let generic_error = editor.error.clone();
    let dirty_confirm_open = editor.dirty_confirm_open;
    let key_input = editor.key_input.clone();
    let content_input = editor.content_input.clone();

    let enabled_projects: Vec<_> = app.config.projects.iter().filter(|p| p.enabled).collect();
    let target_project = app.config.project_by_id(&target_project_id);
    let target_project_name = target_project
        .map(|p| p.name.clone())
        .unwrap_or_else(|| target_project_id.clone());
    let target_project_dot = target_project
        .map(|p| palette.project_color(p.color).0)
        .unwrap_or(palette.accent_primary);

    let single_word_blocked = is_create && is_single_word_without_key(&key_value, &content_value);
    let auto_slug = if is_create && key_value.trim().is_empty() {
        preview_auto_slug(&content_value)
    } else {
        None
    };
    let effective_key = resolve_effective_editor_key(&mode, &key_value, &content_value);
    let existing_entry = effective_key.as_deref().and_then(|k| {
        app.store
            .project(&target_project_id)
            .and_then(|snap| snap.memories.get(k))
    });
    let overwrite_notice_key = if is_create {
        existing_entry.map(|e| e.key.clone())
    } else {
        None
    };

    let current_corpus_bytes = app.store.project_corpus_bytes(&target_project_id);
    let budget_limit = app
        .store
        .project(&target_project_id)
        .and_then(|snap| snap.memory_budget_chars);
    let projected_bytes = projected_corpus_bytes(
        current_corpus_bytes,
        existing_entry,
        effective_key.as_deref().unwrap_or(""),
        &content_value,
    );
    let budget_status = compute_budget_status(projected_bytes, budget_limit);
    let (budget_text, budget_color) = match budget_status {
        Some(status) => {
            let color = match status.level {
                BudgetLevel::Ok => palette.text_muted,
                BudgetLevel::Warning => palette.warning_accent,
                BudgetLevel::Exceeded => palette.error_accent,
            };
            (
                format!(
                    "Projected: {} / {} chars ({}%)",
                    format_count_with_commas(status.used_bytes),
                    format_count_with_commas(status.limit_bytes),
                    status.percent
                ),
                color,
            )
        }
        None => (
            format!("Corpus: {}", format_bytes(projected_bytes)),
            palette.text_muted,
        ),
    };

    let content_chars = content_value.chars().count();
    let entry_bytes = effective_key
        .as_deref()
        .map_or(0, str::len)
        .saturating_add(content_value.len());
    let can_save = can_save_memory(&mode, &key_value, &content_value, submitting);
    let header_title = if is_create {
        "New Memory"
    } else {
        "Edit Memory"
    };
    let save_label = if submitting {
        "Saving…"
    } else if is_create {
        "Save Memory"
    } else {
        "Save Changes"
    };
    let locked_edit_key = match &mode {
        MemoryEditorMode::Edit { key, .. } => Some(key.key.clone()),
        MemoryEditorMode::Create { .. } => None,
    };

    div()
        .id("knowledge-memory-editor")
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .bg(palette.bg_canvas)
        // Sticky 44px editor header
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_none()
                .gap_2()
                .h(px(READER_HEADER_HEIGHT))
                .px_4()
                .bg(palette.bg_surface)
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            Icon::new(AssetIconName::Pencil)
                                .size(px(14.))
                                .text_color(palette.accent_primary),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(header_title),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .flex_none()
                                .gap_1p5()
                                .h(px(22.))
                                .px_2()
                                .rounded(px(5.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .text_size(px(11.5))
                                .text_color(palette.text_secondary)
                                .child(div().size(px(6.)).rounded_full().bg(target_project_dot))
                                .child(target_project_name),
                        )
                        .when_some(locked_edit_key, |this, key_text| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .min_w_0()
                                    .gap_1()
                                    .h(px(22.))
                                    .px_2()
                                    .rounded(px(5.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .font_family(mono_font.clone())
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(
                                        Icon::new(AssetIconName::Lock)
                                            .size(px(11.))
                                            .text_color(palette.text_muted),
                                    )
                                    .child(div().truncate().child(key_text)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .child(
                            Button::new("memory-editor-cancel-btn")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .tooltip("Cancel (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.request_close_memory_editor(None, window, cx);
                                })),
                        )
                        .child(
                            Button::new("memory-editor-save-btn")
                                .primary()
                                .small()
                                .label(save_label)
                                .disabled(!can_save)
                                .tooltip("Save Memory (⌘Enter)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_memory_editor(false, window, cx);
                                })),
                        ),
                ),
        )
        // Inline dirty-state guard strip
        .when(dirty_confirm_open, |this| {
            this.child(
                div()
                    .id("memory-editor-dirty-guard")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .bg(palette.warning_accent.alpha(0.12))
                    .border_b_1()
                    .border_color(palette.warning_accent.alpha(0.4))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .child(div().text_color(palette.warning_accent).child("⚠"))
                            .child("Unsaved changes"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("memory-editor-discard-btn")
                                    .outline()
                                    .small()
                                    .label("Discard")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.discard_memory_editor(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("memory-editor-keep-editing-dirty-btn")
                                    .ghost()
                                    .small()
                                    .label("Keep Editing")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(ref mut ed) = this.knowledge_state.editor {
                                            ed.dirty_confirm_open = false;
                                            ed.pending_action_after_discard = None;
                                            let content = ed.content_input.clone();
                                            content.update(cx, |state, cx| state.focus(window, cx));
                                            this.text_input_focused = true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        })
        // Editor form body (stretches content textarea to fill available height)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_6()
                .py_4()
                .gap_3()
                // Target project picker pills in Create mode when >1 enabled repo
                .when(is_create && enabled_projects.len() > 1, |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_muted)
                                    .child("PROJECT"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .children(enabled_projects.iter().enumerate().map(
                                        |(idx, proj)| {
                                            let active = proj.id == target_project_id;
                                            let dot = palette.project_color(proj.color).0;
                                            let pid = proj.id.clone();
                                            div()
                                                .id(("memory-editor-project-pill", idx))
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1p5()
                                                .h(px(26.))
                                                .px_2p5()
                                                .rounded(px(6.))
                                                .border_1()
                                                .border_color(if active {
                                                    palette.accent_primary
                                                } else {
                                                    palette.border_subtle
                                                })
                                                .bg(if active {
                                                    palette.bg_selected
                                                } else {
                                                    palette.bg_surface
                                                })
                                                .text_size(px(12.5))
                                                .font_weight(if active {
                                                    FontWeight::MEDIUM
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if active {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    if active {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_surface_hover)
                                                    }
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(ref mut ed) =
                                                        this.knowledge_state.editor
                                                        && let MemoryEditorMode::Create {
                                                            ref mut target_project_id,
                                                        } = ed.mode
                                                    {
                                                        *target_project_id = pid.clone();
                                                        ed.budget_exceeded_error = None;
                                                        ed.error = None;
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(div().size(px(7.)).rounded_full().bg(dot))
                                                .child(proj.name.clone())
                                        },
                                    )),
                            ),
                    )
                })
                // Optional key input in Create mode with live auto-slug, single-word guardrail & overwrite notice
                .when(is_create, |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(palette.text_muted)
                                            .child("KEY (OPTIONAL)"),
                                    )
                                    .when_some(auto_slug, |this, slug| {
                                        this.child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1()
                                                .text_size(px(11.5))
                                                .text_color(palette.text_muted)
                                                .child("Auto-slug:")
                                                .child(
                                                    div()
                                                        .px_1p5()
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(palette.bg_sidebar)
                                                        .border_1()
                                                        .border_color(palette.border_subtle)
                                                        .font_family(mono_font.clone())
                                                        .text_color(palette.text_secondary)
                                                        .child(slug),
                                                ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .child(Input::new(&key_input).small().cleanable(true)),
                            )
                            .when(single_word_blocked, |this| {
                                this.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .text_size(px(12.))
                                        .text_color(palette.warning_accent)
                                        .child("⚠")
                                        .child("Single-word memories require an explicit key"),
                                )
                            })
                            .when_some(overwrite_notice_key, |this, existing_key| {
                                this.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .px_2p5()
                                        .py_1()
                                        .rounded(px(5.))
                                        .bg(palette.warning_accent.alpha(0.1))
                                        .border_1()
                                        .border_color(palette.warning_accent.alpha(0.35))
                                        .text_size(px(12.))
                                        .text_color(palette.warning_accent)
                                        .child("⚠")
                                        .child("Key")
                                        .child(
                                            div()
                                                .font_family(mono_font.clone())
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(existing_key),
                                        )
                                        .child("already exists — saving will overwrite it."),
                                )
                            }),
                    )
                })
                // Full-height content Markdown textarea
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(180.))
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .flex_none()
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_muted)
                                        .child("CONTENT (MARKDOWN)"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child("⌘Enter to save"),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h(px(160.))
                                .child(Textarea::new(&content_input).h_full()),
                        ),
                ),
        )
        // Budget exceeded (--force) recovery banner
        .when_some(budget_exceeded, |this, (message, hint)| {
            this.child(
                div()
                    .id("memory-budget-exceeded-banner")
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .mx_6()
                    .mb_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.error_accent.alpha(0.1))
                    .border_1()
                    .border_color(palette.error_accent.alpha(0.45))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.error_accent)
                                    .child("⊘")
                                    .child(message),
                            )
                            .when_some(hint, |this, h| {
                                this.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.text_secondary)
                                        .child(h),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("memory-save-force-btn")
                                    .primary()
                                    .small()
                                    .label("Save Anyway (--force)")
                                    .disabled(submitting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_memory_editor(true, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("memory-budget-keep-editing-btn")
                                    .outline()
                                    .small()
                                    .label("Keep Editing")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(ref mut ed) = this.knowledge_state.editor {
                                            ed.budget_exceeded_error = None;
                                            let content = ed.content_input.clone();
                                            content.update(cx, |state, cx| state.focus(window, cx));
                                            this.text_input_focused = true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        })
        // Generic error banner (non-budget errors)
        .when_some(generic_error, |this, err| {
            this.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap_1p5()
                    .mx_6()
                    .mb_2()
                    .px_3()
                    .py_2()
                    .rounded(px(6.))
                    .bg(palette.error_accent.alpha(0.1))
                    .border_1()
                    .border_color(palette.error_accent.alpha(0.4))
                    .text_size(px(12.5))
                    .text_color(palette.error_accent)
                    .child("⊘")
                    .child(err),
            )
        })
        // Live size & budget footer
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_none()
                .h(px(36.))
                .px_6()
                .bg(palette.bg_surface)
                .border_t_1()
                .border_color(palette.border_subtle)
                .font_family(mono_font.clone())
                .text_size(px(11.5))
                .child(div().text_color(palette.text_muted).child(format!(
                    "{} chars · {}",
                    format_count_with_commas(content_chars),
                    format_bytes(entry_bytes)
                )))
                .child(div().text_color(budget_color).child(budget_text)),
        )
        .into_any_element()
}

fn render_kv_list_pane(
    app: &BeadboardApp,
    rows: &[KvRow],
    selected_id: Option<&(String, String)>,
    is_all_projects: bool,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut list = div()
        .id("knowledge-kv-list")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&app.knowledge_state.list_scroll_handle)
        .bg(palette.bg_canvas)
        .border_r_1()
        .border_color(palette.border_subtle);

    for (idx, row) in rows.iter().enumerate() {
        let is_selected =
            selected_id.is_some_and(|(pid, k)| pid == &row.project_id && k == &row.entry.key);
        let id_for_click = (row.project_id.clone(), row.entry.key.clone());
        let project_dot = palette.project_color(row.project_color).0;
        let project_name = row.project_name.clone();
        let size_text = format_bytes(row.entry.key.len().saturating_add(row.entry.value.len()));
        let preview = plain_text_preview(&row.entry.value, 140);
        let preview_text = if preview.is_empty() {
            "(empty)".to_owned()
        } else {
            preview
        };

        list = list.child(
            div()
                .id(("knowledge-kv-row", idx))
                .relative()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .min_h(px(56.))
                .px_3()
                .py_2()
                .gap_1()
                .border_b_1()
                .border_color(palette.border_subtle)
                .bg(if is_selected {
                    palette.bg_selected
                } else {
                    palette.bg_canvas
                })
                .cursor_pointer()
                .hover(|s| {
                    if is_selected {
                        s
                    } else {
                        s.bg(palette.bg_surface_hover)
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.knowledge_state.selected_kv = Some(id_for_click.clone());
                    this.active_pane = ActivePane::MainView;
                    this.focus_handle.focus(window, cx);
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }))
                .when(is_selected, |this| {
                    this.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(px(2.))
                            .bg(palette.accent_primary),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .min_w_0()
                                .flex_1()
                                .when(is_all_projects, |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .size(px(7.))
                                            .rounded_full()
                                            .bg(project_dot),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_family(mono_font.clone())
                                            .text_size(px(11.))
                                            .text_color(palette.text_muted)
                                            .child(format!("{project_name}/")),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(row.entry.key.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(mono_font.clone())
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(size_text),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .line_height(px(16.5))
                        .text_color(palette.text_secondary)
                        .line_clamp(2)
                        .child(preview_text),
                ),
        );
    }

    list
}

fn render_kv_reader_pane(
    app: &BeadboardApp,
    selected: Option<&KvRow>,
    is_all_projects: bool,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let Some(row) = selected else {
        return div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .bg(palette.bg_canvas)
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(palette.text_muted)
                    .child("Select a KV entry to inspect its value"),
            )
            .into_any_element();
    };

    let pretty_json = try_pretty_json(&row.entry.value);
    let has_pretty = pretty_json.is_some();
    let show_raw = app.knowledge_state.show_raw_kv;
    let display_value = match (&pretty_json, show_raw) {
        (Some(pretty), false) => pretty.clone(),
        _ => row.entry.value.clone(),
    };
    let project_dot = palette.project_color(row.project_color).0;
    let project_name = row.project_name.clone();
    let key_for_copy = row.entry.key.clone();
    let value_for_copy = row.entry.value.clone();
    let size_label = format_bytes(row.entry.key.len().saturating_add(row.entry.value.len()));

    div()
        .id("knowledge-kv-reader")
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .bg(palette.bg_canvas)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_none()
                .gap_2()
                .h(px(READER_HEADER_HEIGHT))
                .px_4()
                .bg(palette.bg_surface)
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .when(is_all_projects, |this| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .flex_none()
                                    .gap_1p5()
                                    .h(px(22.))
                                    .px_2()
                                    .rounded(px(5.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(11.5))
                                    .text_color(palette.text_secondary)
                                    .child(div().size(px(6.)).rounded_full().bg(project_dot))
                                    .child(project_name),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .flex_none()
                                .gap_1()
                                .h(px(22.))
                                .px_2()
                                .rounded(px(5.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_muted)
                                .child(Icon::new(AssetIconName::Lock).size(px(11.)))
                                .child("Read-only"),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font.clone())
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(row.entry.key.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(mono_font.clone())
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(size_label),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .gap_1p5()
                        .when(has_pretty, |this| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_0p5()
                                    .p(px(2.))
                                    .rounded(px(6.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .child(render_mode_chip(
                                        "kv-view-pretty",
                                        "Pretty",
                                        !show_raw,
                                        palette,
                                        cx.listener(|this, _, _, cx| {
                                            this.knowledge_state.show_raw_kv = false;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(render_mode_chip(
                                        "kv-view-raw",
                                        "Raw",
                                        show_raw,
                                        palette,
                                        cx.listener(|this, _, _, cx| {
                                            this.knowledge_state.show_raw_kv = true;
                                            cx.notify();
                                        }),
                                    )),
                            )
                        })
                        .child(
                            Button::new("kv-copy-key-btn")
                                .outline()
                                .small()
                                .icon(IconName::Copy)
                                .label("Copy Key")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        key_for_copy.clone(),
                                    ));
                                    this.push_toast(ToastLevel::Success, "Copied KV key", None, cx);
                                })),
                        )
                        .child(
                            Button::new("kv-copy-value-btn")
                                .outline()
                                .small()
                                .icon(IconName::Copy)
                                .label("Copy Value")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        value_for_copy.clone(),
                                    ));
                                    this.push_toast(
                                        ToastLevel::Success,
                                        "Copied KV value",
                                        None,
                                        cx,
                                    );
                                })),
                        ),
                ),
        )
        .child(
            div()
                .id("knowledge-kv-reader-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(28.))
                .py(px(20.))
                .child(
                    div().w_full().max_w(px(EDITORIAL_MAX_WIDTH)).child(
                        div()
                            .w_full()
                            .p_4()
                            .rounded(px(6.))
                            .bg(palette.bg_sidebar)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .font_family(mono_font.clone())
                            .text_size(px(12.5))
                            .line_height(px(19.))
                            .text_color(palette.text_primary)
                            .child(display_value),
                    ),
                ),
        )
        .into_any_element()
}

fn render_empty_memories_state(
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .id("knowledge-empty-memories")
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .bg(palette.bg_canvas)
        .px_6()
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .max_w(px(520.))
                .p_8()
                .rounded(px(10.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(48.))
                        .rounded(px(12.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .child(
                            Icon::new(AssetIconName::BookOpen)
                                .size(px(28.))
                                .text_color(palette.accent_primary),
                        ),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child("No persistent memories yet"),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.5))
                        .text_color(palette.text_secondary)
                        .child(
                            "Store durable architecture decisions, commands, and invariants inside Beads KV via `bd remember` so every agent session recalls them.",
                        ),
                )
                .child(
                    div().pt_1().child(
                        Button::new("empty-remember-first-btn")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("Remember First Memory")
                            .tooltip("Remember New Memory (n)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_memory_create(None, window, cx);
                            })),
                    ),
                )
                .child(
                    div()
                        .id("empty-remember-cli-pill")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .mt_1()
                        .px_3()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .border_color(palette.border_strong)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                EXAMPLE_REMEMBER_CLI.to_owned(),
                            ));
                            this.push_toast(
                                ToastLevel::Success,
                                "Copied example `bd remember` command",
                                None,
                                cx,
                            );
                        }))
                        .child(
                            div()
                                .font_family(mono_font.clone())
                                .text_size(px(11.5))
                                .text_color(palette.text_secondary)
                                .child(EXAMPLE_REMEMBER_CLI),
                        )
                        .child(
                            Icon::new(IconName::Copy)
                                .size(px(12.))
                                .text_color(palette.text_muted),
                        ),
                ),
        )
}

fn render_no_search_matches_state(
    noun: &'static str,
    query: &str,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let query_owned = query.to_owned();
    div()
        .id("knowledge-empty-search")
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .bg(palette.bg_canvas)
        .px_6()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(format!("No {noun} match"))
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .font_family(mono_font.clone())
                        .text_size(px(12.5))
                        .child(query_owned),
                ),
        )
        .child(
            Button::new("knowledge-clear-search-btn")
                .outline()
                .small()
                .label("Clear Search (Esc)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.clear_knowledge_search(window, cx);
                })),
        )
}

fn render_empty_kv_state(palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .id("knowledge-empty-kv")
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2p5()
        .bg(palette.bg_canvas)
        .px_6()
        .child(
            Icon::new(AssetIconName::Database)
                .size(px(28.))
                .text_color(palette.text_muted),
        )
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child("No KV entries in scope"),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(palette.text_secondary)
                .child("Non-memory.* keys set via `bd kv set` appear here read-only."),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn format_count_with_commas_inserts_separators() {
        assert_eq!(format_count_with_commas(0), "0");
        assert_eq!(format_count_with_commas(999), "999");
        assert_eq!(format_count_with_commas(1000), "1,000");
        assert_eq!(format_count_with_commas(4210), "4,210");
        assert_eq!(format_count_with_commas(1_234_567), "1,234,567");
    }

    #[test]
    fn format_sync_age_formats_honest_relative_durations() {
        let now = Utc::now();
        assert_eq!(format_sync_age(now, now), "just now");
        assert_eq!(format_sync_age(now - Duration::seconds(4), now), "just now");
        assert_eq!(format_sync_age(now - Duration::seconds(12), now), "12s ago");
        assert_eq!(format_sync_age(now - Duration::seconds(300), now), "5m ago");
        assert_eq!(
            format_sync_age(now - Duration::seconds(7200), now),
            "2h ago"
        );
        assert_eq!(
            format_sync_age(now - Duration::seconds(172_800), now),
            "2d ago"
        );
    }

    #[test]
    fn knowledge_view_state_defaults_grouped_and_resolves_effective_selection() {
        let state = KnowledgeViewState::default();
        assert!(state.is_grouped());
        assert_eq!(state.active_tab, KnowledgeTab::Memories);

        let rows = vec![
            MemoryRow {
                key: MemoryKey::new("p1", "alpha"),
                project_name: "P1".to_owned(),
                project_color: crate::config::ProjectColor::Indigo,
                entry: crate::beads::types::MemoryEntry {
                    key: "alpha".to_owned(),
                    value: "first".to_owned(),
                },
            },
            MemoryRow {
                key: MemoryKey::new("p1", "beta"),
                project_name: "P1".to_owned(),
                project_color: crate::config::ProjectColor::Indigo,
                entry: crate::beads::types::MemoryEntry {
                    key: "beta".to_owned(),
                    value: "second".to_owned(),
                },
            },
        ];

        assert_eq!(
            state
                .effective_selected_memory(&rows)
                .map(|r| r.key.key.as_str()),
            Some("alpha")
        );

        let mut selected_state = KnowledgeViewState {
            selected_memory: Some(MemoryKey::new("p1", "beta")),
            ..Default::default()
        };
        assert_eq!(
            selected_state
                .effective_selected_memory(&rows)
                .map(|r| r.key.key.as_str()),
            Some("beta")
        );

        selected_state.selected_memory = Some(MemoryKey::new("p1", "missing"));
        assert_eq!(
            selected_state
                .effective_selected_memory(&rows)
                .map(|r| r.key.key.as_str()),
            Some("alpha")
        );
    }

    #[test]
    fn editor_dirty_detection_and_single_word_save_gating() {
        let create = MemoryEditorMode::Create {
            target_project_id: "p1".to_owned(),
        };
        assert!(!is_editor_dirty(&create, "", ""));
        assert!(!is_editor_dirty(&create, "   ", "   "));
        assert!(is_editor_dirty(&create, "my-key", ""));
        assert!(is_editor_dirty(&create, "", "some value"));

        assert!(!can_save_memory(&create, "", "", false));
        assert!(!can_save_memory(&create, "", "   ", false));
        // Single word without key is rejected by bd remember.
        assert!(!can_save_memory(&create, "", "solo", false));
        assert!(can_save_memory(&create, "explicit-key", "solo", false));
        assert!(can_save_memory(&create, "", "two words", false));
        assert!(!can_save_memory(&create, "k", "two words", true));

        assert_eq!(
            resolve_effective_editor_key(&create, "my-key", "two words"),
            Some("my-key".to_owned())
        );
        assert_eq!(
            resolve_effective_editor_key(&create, "", "Dolt Locking Rule"),
            Some("dolt-locking-rule".to_owned())
        );
        assert_eq!(resolve_effective_editor_key(&create, "", "solo"), None);

        let edit = MemoryEditorMode::Edit {
            key: MemoryKey::new("p1", "dolt-lock"),
            original_value: "Original content".to_owned(),
        };
        assert!(!is_editor_dirty(&edit, "", "Original content"));
        assert!(is_editor_dirty(&edit, "", "Updated content"));
        assert!(is_editor_dirty(&edit, "", "Original content "));
        // In Edit mode, single-word content is allowed because key is already locked.
        assert!(can_save_memory(&edit, "", "solo", false));
        assert!(!can_save_memory(&edit, "", "   ", false));
        assert!(!can_save_memory(&edit, "", "updated", true));
        assert_eq!(
            resolve_effective_editor_key(&edit, "", "anything"),
            Some("dolt-lock".to_owned())
        );
    }

    #[test]
    fn resolve_target_project_adjacent_key_and_list_navigation() {
        let mut config = AppConfig::default();
        config.add_or_update_project(crate::config::ProjectConfig {
            id: "a".into(),
            name: "Alpha".into(),
            path: "/tmp/a".into(),
            color: crate::config::ProjectColor::Indigo,
            pinned: false,
            enabled: true,
            prefix: Some("A".into()),
        });
        config.add_or_update_project(crate::config::ProjectConfig {
            id: "b".into(),
            name: "Beta".into(),
            path: "/tmp/b".into(),
            color: crate::config::ProjectColor::Emerald,
            pinned: false,
            enabled: true,
            prefix: Some("B".into()),
        });

        let sel_b = MemoryKey::new("b", "k1");
        assert_eq!(
            resolve_remember_target_project(
                Some("a"),
                Some(&sel_b),
                &ProjectScope::SingleProject("b".into()),
                &config
            )
            .as_deref(),
            Some("a")
        );
        assert_eq!(
            resolve_remember_target_project(
                None,
                Some(&sel_b),
                &ProjectScope::SingleProject("a".into()),
                &config
            )
            .as_deref(),
            Some("b")
        );
        assert_eq!(
            resolve_remember_target_project(
                None,
                None,
                &ProjectScope::SingleProject("b".into()),
                &config
            )
            .as_deref(),
            Some("b")
        );
        assert_eq!(
            resolve_remember_target_project(None, None, &ProjectScope::AllProjects, &config)
                .as_deref(),
            Some("a")
        );

        let rows = vec![
            MemoryRow {
                key: MemoryKey::new("a", "k1"),
                project_name: "Alpha".into(),
                project_color: crate::config::ProjectColor::Indigo,
                entry: crate::beads::types::MemoryEntry {
                    key: "k1".into(),
                    value: "v1".into(),
                },
            },
            MemoryRow {
                key: MemoryKey::new("a", "k2"),
                project_name: "Alpha".into(),
                project_color: crate::config::ProjectColor::Indigo,
                entry: crate::beads::types::MemoryEntry {
                    key: "k2".into(),
                    value: "v2".into(),
                },
            },
            MemoryRow {
                key: MemoryKey::new("a", "k3"),
                project_name: "Alpha".into(),
                project_color: crate::config::ProjectColor::Indigo,
                entry: crate::beads::types::MemoryEntry {
                    key: "k3".into(),
                    value: "v3".into(),
                },
            },
        ];

        assert_eq!(
            adjacent_memory_key(&rows, &MemoryKey::new("a", "k1")),
            Some(MemoryKey::new("a", "k2"))
        );
        assert_eq!(
            adjacent_memory_key(&rows, &MemoryKey::new("a", "k3")),
            Some(MemoryKey::new("a", "k2"))
        );
        assert_eq!(
            adjacent_memory_key(&rows[..1], &MemoryKey::new("a", "k1")),
            None
        );

        assert_eq!(move_selection_index(0, None, true), None);
        assert_eq!(move_selection_index(3, Some(0), true), Some(1));
        assert_eq!(move_selection_index(3, Some(2), true), Some(2));
        assert_eq!(move_selection_index(3, Some(2), false), Some(1));
        assert_eq!(move_selection_index(3, Some(0), false), Some(0));

        let groups = vec![
            ProjectMemoryGroup {
                project_id: "a".into(),
                project_name: "Alpha".into(),
                project_color: crate::config::ProjectColor::Indigo,
                pinned: false,
                budget_chars: None,
                corpus_bytes: 10,
                items: vec![rows[0].clone(), rows[1].clone()],
            },
            ProjectMemoryGroup {
                project_id: "b".into(),
                project_name: "Beta".into(),
                project_color: crate::config::ProjectColor::Emerald,
                pinned: false,
                budget_chars: None,
                corpus_bytes: 5,
                items: vec![rows[2].clone()],
            },
        ];
        let mut collapsed = HashSet::new();
        collapsed.insert("a".to_owned());
        let visible = visible_memory_rows(&groups, &collapsed, true);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].key, MemoryKey::new("a", "k3"));
        // child indices: 0=hdr(a), 1=hdr(b), 2=row(k3)
        assert_eq!(
            memory_list_child_index(&groups, &collapsed, true, &MemoryKey::new("a", "k3")),
            Some(2)
        );
    }
}
