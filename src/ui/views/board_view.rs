//! View 2: Kanban Board with smart custom statuses, honest blocked-card cues,
//! and native GPUI drag-and-drop with optimistic updates and rollback.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;

use chrono::Utc;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AppContext as _, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, prelude::FluentBuilder as _, px,
};

use crate::beads::types::{BdError, Bead, BeadKey, StatusCategory, StatusDef, UpdateBeadInput};
use crate::config::AppConfig;
use crate::store::{ComputedBeadState, ProjectScope, format_relative_age};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ToastLevel;
use crate::ui::theme::{BeadPalette, StatusStyle};

pub const COL_BACKLOG: &str = "backlog";
pub const COL_READY: &str = "ready";
pub const COL_IN_PROGRESS: &str = "in_progress";
pub const COL_BLOCKED: &str = "blocked";
pub const COL_DONE: &str = "done";

const COLUMN_WIDTH: f32 = 260.0;
const COLUMN_HEADER_HEIGHT: f32 = 36.0;
const UNBLOCK_HIGHLIGHT_MS: i64 = 600;

/// Interactive state for the Kanban Board view.
#[derive(Default)]
pub struct BoardViewState {
    /// In All Projects mode, custom statuses group into canonical category columns
    /// by default; toggling this expands each custom status into its own column.
    pub show_custom_columns_all_projects: bool,
    /// Optimistic target column/status override while a `RepoActor` mutation is in flight.
    pub optimistic_overrides: HashMap<BeadKey, String>,
    /// Beads currently awaiting confirmation from an in-flight `bd` mutation.
    pub pending_keys: HashSet<BeadKey>,
    /// Currently dragged card, if a board drag operation is in progress.
    pub dragged_card: Option<BeadKey>,
}

/// Native GPUI drag payload and ghost preview view for a Kanban card.
#[derive(Clone, Debug)]
pub struct DraggedBoardCard {
    pub key: BeadKey,
    pub title: String,
    pub source_column: String,
}

impl Render for DraggedBoardCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = BeadPalette::from_app(cx);
        let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

        div()
            .w(px(COLUMN_WIDTH - 16.0))
            .p_2p5()
            .rounded(px(6.))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.accent_primary)
            .shadow_md()
            .opacity(0.95)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .font_family(mono_font)
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(self.key.id.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(17.))
                    .text_color(palette.text_primary)
                    .child(self.title.clone()),
            )
    }
}

/// Semantic kind of a Kanban board column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardColumnKind {
    Backlog,
    Ready,
    InProgress,
    Blocked,
    Done,
    Custom(StatusCategory),
}

/// Column definition computed from project scope, custom statuses, and filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardColumn {
    /// Canonical column ID (`backlog`, `ready`, `in_progress`, `blocked`, `done`)
    /// or normalized lowercase custom status name.
    pub id: String,
    pub title: String,
    pub glyph: &'static str,
    pub kind: BoardColumnKind,
    /// Target `bd` status string passed on drop (`deferred`, `open`, `in_progress`,
    /// `blocked`, `closed`, or the custom status name).
    pub target_status: String,
    pub is_custom: bool,
}

/// Resulting mutation action for a validated Kanban drop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardDropAction {
    NoOp,
    Close,
    Reopen,
    UpdateStatus(String),
}

/// Validation result for dropping a card onto a Kanban column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardDropValidation {
    Allow(BoardDropAction),
    RejectBlocked { message: String },
}

/// Build ordered Kanban columns for the current project scope and status definitions.
///
/// - In `SingleProject`, custom statuses are auto-inserted into their semantic slots:
///   `Frozen` after Backlog, `Active` after Ready, `Wip` after In Progress, `Done` before Done.
/// - In `AllProjects`, custom statuses are grouped into canonical columns unless
///   `show_custom_columns_all_projects` is enabled.
/// - When `hide_closed` is `true`, Done (and custom `Done`) columns are omitted.
pub fn build_board_columns(
    project_scope: &ProjectScope,
    statuses_by_project: &HashMap<String, Vec<StatusDef>>,
    show_custom_columns_all_projects: bool,
    hide_closed: bool,
) -> Vec<BoardColumn> {
    let custom_defs = collect_custom_statuses(
        project_scope,
        statuses_by_project,
        show_custom_columns_all_projects,
    );

    let mut frozen_custom = Vec::new();
    let mut active_custom = Vec::new();
    let mut wip_custom = Vec::new();
    let mut done_custom = Vec::new();

    for def in custom_defs {
        let col = BoardColumn {
            id: def.name.trim().to_ascii_lowercase(),
            title: format_status_label(&def.name),
            glyph: "◈",
            kind: BoardColumnKind::Custom(def.category),
            target_status: def.name.trim().to_owned(),
            is_custom: true,
        };
        match def.category {
            StatusCategory::Frozen => frozen_custom.push(col),
            StatusCategory::Active => active_custom.push(col),
            StatusCategory::Wip => wip_custom.push(col),
            StatusCategory::Done => done_custom.push(col),
        }
    }

    let mut columns = Vec::with_capacity(
        5 + frozen_custom.len() + active_custom.len() + wip_custom.len() + done_custom.len(),
    );

    columns.push(BoardColumn {
        id: COL_BACKLOG.to_owned(),
        title: "Backlog".to_owned(),
        glyph: "◌",
        kind: BoardColumnKind::Backlog,
        target_status: "deferred".to_owned(),
        is_custom: false,
    });
    columns.extend(frozen_custom);

    columns.push(BoardColumn {
        id: COL_READY.to_owned(),
        title: "Ready".to_owned(),
        glyph: "○",
        kind: BoardColumnKind::Ready,
        target_status: "open".to_owned(),
        is_custom: false,
    });
    columns.extend(active_custom);

    columns.push(BoardColumn {
        id: COL_IN_PROGRESS.to_owned(),
        title: "In Progress".to_owned(),
        glyph: "◐",
        kind: BoardColumnKind::InProgress,
        target_status: "in_progress".to_owned(),
        is_custom: false,
    });
    columns.extend(wip_custom);

    columns.push(BoardColumn {
        id: COL_BLOCKED.to_owned(),
        title: "Blocked".to_owned(),
        glyph: "⊘",
        kind: BoardColumnKind::Blocked,
        target_status: "blocked".to_owned(),
        is_custom: false,
    });

    if !hide_closed {
        columns.extend(done_custom);
        columns.push(BoardColumn {
            id: COL_DONE.to_owned(),
            title: "Done".to_owned(),
            glyph: "✓",
            kind: BoardColumnKind::Done,
            target_status: "closed".to_owned(),
            is_custom: false,
        });
    }

    columns
}

/// Classify a bead into its target Kanban column ID, respecting any in-flight
/// `optimistic_override` first.
pub fn classify_bead_column(
    bead: &Bead,
    computed: &ComputedBeadState,
    status_category: StatusCategory,
    columns: &[BoardColumn],
    optimistic_override: Option<&str>,
) -> String {
    if let Some(raw_override) = optimistic_override {
        let over = raw_override.trim().to_ascii_lowercase();
        if !over.is_empty() {
            if let Some(col) = columns
                .iter()
                .find(|c| c.id == over || c.target_status.trim().eq_ignore_ascii_case(&over))
            {
                return col.id.clone();
            }
            return canonical_column_for_status(&over, StatusCategory::default_for_name(&over))
                .to_owned();
        }
    }

    let lower = bead.status.trim().to_ascii_lowercase();

    // Done / closed beads.
    if computed.is_closed
        || status_category == StatusCategory::Done
        || matches!(lower.as_str(), "closed" | "tombstone")
    {
        if let Some(col) = columns.iter().find(|c| c.is_custom && c.id == lower) {
            return col.id.clone();
        }
        return COL_DONE.to_owned();
    }

    // Explicitly blocked status.
    if lower == "blocked" {
        return COL_BLOCKED.to_owned();
    }

    // Frozen / deferred / backlog.
    if matches!(lower.as_str(), "deferred" | "backlog") {
        return COL_BACKLOG.to_owned();
    }

    // Active WIP statuses.
    if matches!(lower.as_str(), "in_progress" | "in-progress" | "hooked") {
        return COL_IN_PROGRESS.to_owned();
    }

    // Open / ready: surface unmet dependency blockers honestly in Blocked.
    if matches!(lower.as_str(), "open" | "ready") {
        return if computed.is_blocked {
            COL_BLOCKED.to_owned()
        } else {
            COL_READY.to_owned()
        };
    }

    // Expanded custom status column match.
    if let Some(col) = columns.iter().find(|c| c.is_custom && c.id == lower) {
        return col.id.clone();
    }

    // Grouped custom status fallback (e.g., All Projects canonical mode).
    if status_category == StatusCategory::Active && computed.is_blocked {
        return COL_BLOCKED.to_owned();
    }
    canonical_column_for_status(&lower, status_category).to_owned()
}

/// Validate dropping `key` from `source_column` onto `target_column`.
///
/// Dependency-blocked beads cannot be dragged directly into `Ready` — returns
/// [`BoardDropValidation::RejectBlocked`] with an explicit warning message naming blockers.
pub fn validate_board_drop(
    key: &BeadKey,
    source_column: &str,
    target_column: &BoardColumn,
    computed: &ComputedBeadState,
) -> BoardDropValidation {
    if source_column == target_column.id {
        return BoardDropValidation::Allow(BoardDropAction::NoOp);
    }

    if target_column.id == COL_READY && !computed.unmet_blockers.is_empty() {
        let blocker_ids = computed
            .unmet_blockers
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return BoardDropValidation::RejectBlocked {
            message: format!(
                "{} is still blocked by {} — resolve or unlink blockers first.",
                key.id, blocker_ids
            ),
        };
    }

    let action = match target_column.kind {
        BoardColumnKind::Done => BoardDropAction::Close,
        BoardColumnKind::Ready if computed.is_closed => BoardDropAction::Reopen,
        BoardColumnKind::Ready => BoardDropAction::UpdateStatus("open".to_owned()),
        BoardColumnKind::Backlog => BoardDropAction::UpdateStatus("deferred".to_owned()),
        BoardColumnKind::InProgress => BoardDropAction::UpdateStatus("in_progress".to_owned()),
        BoardColumnKind::Blocked => BoardDropAction::UpdateStatus("blocked".to_owned()),
        BoardColumnKind::Custom(_) => {
            BoardDropAction::UpdateStatus(target_column.target_status.clone())
        }
    };

    BoardDropValidation::Allow(action)
}

/// Render the Kanban Board view (View 2).
pub fn render_board_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let now = Utc::now();
    let is_all_projects = matches!(app.project_scope, ProjectScope::AllProjects);
    let has_projects = !app.config.projects.is_empty();

    let statuses_by_project: HashMap<String, Vec<StatusDef>> = app
        .store
        .projects()
        .iter()
        .map(|(id, snap)| (id.clone(), snap.statuses.clone()))
        .collect();

    let has_custom_statuses =
        !collect_custom_statuses(&app.project_scope, &statuses_by_project, true).is_empty();

    let columns = build_board_columns(
        &app.project_scope,
        &statuses_by_project,
        app.board_state.show_custom_columns_all_projects,
        app.filter.hide_closed,
    );

    let keys = app
        .store
        .index()
        .query_keys(&app.filter, app.sort, &app.config);

    let mut grouped: HashMap<String, Vec<BeadKey>> = HashMap::with_capacity(columns.len());
    for col in &columns {
        grouped.insert(col.id.clone(), Vec::new());
    }
    for key in keys {
        let Some(bead) = app.store.get_bead(&key) else {
            continue;
        };
        let Some(computed) = app.store.get_computed(&key) else {
            continue;
        };
        let category = app
            .store
            .index()
            .status_category(&key.project_id, &bead.status);
        let override_status = app
            .board_state
            .optimistic_overrides
            .get(&key)
            .map(String::as_str);
        let col_id = classify_bead_column(bead, computed, category, &columns, override_status);
        if let Some(bucket) = grouped.get_mut(&col_id) {
            bucket.push(key);
        }
    }

    let custom_count_label = if is_all_projects {
        collect_custom_statuses(&ProjectScope::AllProjects, &statuses_by_project, true).len()
    } else {
        0
    };
    let show_toolbar = is_all_projects && has_custom_statuses;

    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .bg(palette.bg_canvas)
        .when(show_toolbar, |this| {
            this.child(render_board_toolbar(
                app.board_state.show_custom_columns_all_projects,
                custom_count_label,
                palette,
                cx,
            ))
        })
        .child(if !has_projects {
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Connect a repository to view its Kanban board")
                .into_any_element()
        } else {
            let mut board_row = div()
                .id("board-columns-scroll")
                .flex()
                .flex_1()
                .flex_row()
                .items_stretch()
                .gap_3()
                .p_3()
                .min_h_0()
                .min_w_0()
                .overflow_x_scroll();

            for col in &columns {
                let col_keys = grouped.remove(&col.id).unwrap_or_default();
                board_row = board_row.child(render_board_column(
                    app,
                    col,
                    &col_keys,
                    is_all_projects,
                    palette,
                    &mono_font,
                    now,
                    cx,
                ));
            }

            board_row.into_any_element()
        })
}

fn render_board_toolbar(
    expanded: bool,
    custom_count: usize,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let toggle_bg = if expanded {
        palette.bg_selected
    } else {
        palette.bg_surface
    };
    let toggle_border = if expanded {
        palette.accent_primary.alpha(0.55)
    } else {
        palette.border_subtle
    };
    let toggle_text = if expanded {
        palette.accent_primary
    } else {
        palette.text_secondary
    };
    let hover_bg = palette.bg_surface_hover;
    let noun = if custom_count == 1 {
        "custom status"
    } else {
        "custom statuses"
    };

    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .justify_between()
        .h(px(30.))
        .px_3()
        .border_b_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_canvas)
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(format!(
                    "All Projects · {custom_count} {noun} {}",
                    if expanded {
                        "expanded"
                    } else {
                        "grouped into canonical columns"
                    }
                )),
        )
        .child(
            div()
                .id("board-toggle-custom-columns")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(22.))
                .px_2()
                .rounded(px(5.))
                .bg(toggle_bg)
                .border_1()
                .border_color(toggle_border)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(toggle_text)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.board_state.show_custom_columns_all_projects =
                        !this.board_state.show_custom_columns_all_projects;
                    cx.notify();
                }))
                .child("◈")
                .child("Show custom columns"),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_board_column(
    app: &BeadboardApp,
    column: &BoardColumn,
    keys: &[BeadKey],
    is_all_projects: bool,
    palette: &BeadPalette,
    mono_font: &SharedString,
    now: chrono::DateTime<Utc>,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let header_style = column_header_style(column, palette);
    let col_id_for_drop = column.clone();
    let col_id_for_style = column.id.clone();
    let accent_primary = palette.accent_primary;
    let drag_tint = palette
        .accent_primary
        .alpha(if palette.is_dark { 0.10 } else { 0.06 });
    let count = keys.len();
    let col_dom_id: SharedString = format!("board-col-{}", column.id).into();
    let col_scroll_id: SharedString = format!("board-col-scroll-{}", column.id).into();

    let mut card_list = div()
        .id(col_scroll_id)
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p_2()
        .flex()
        .flex_col()
        .gap_2();

    if keys.is_empty() {
        card_list = card_list.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(px(64.))
                .rounded(px(6.))
                .border_1()
                .border_dashed()
                .border_color(palette.border_subtle)
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("Drop cards here"),
        );
    } else {
        for (idx, key) in keys.iter().enumerate() {
            if let Some(card) = render_board_card(
                app,
                key,
                column,
                idx,
                is_all_projects,
                palette,
                mono_font,
                now,
                cx,
            ) {
                card_list = card_list.child(card);
            }
        }
    }

    div()
        .id(col_dom_id)
        .flex()
        .flex_col()
        .flex_none()
        .w(px(COLUMN_WIDTH))
        .h_full()
        .min_h_0()
        .rounded(px(8.))
        .bg(palette.bg_sidebar)
        .border_1()
        .border_color(palette.border_subtle)
        .overflow_hidden()
        .drag_over::<DraggedBoardCard>(move |style, dragged, _window, _cx| {
            if dragged.source_column == col_id_for_style {
                style
            } else {
                style.border_color(accent_primary).bg(drag_tint)
            }
        })
        .on_drop(
            cx.listener(move |this, dragged: &DraggedBoardCard, _window, cx| {
                handle_board_drop(this, dragged, &col_id_for_drop, cx);
            }),
        )
        // Sticky column header
        .child(
            div()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(COLUMN_HEADER_HEIGHT))
                .px_3()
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
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(header_style.glyph_color)
                                .child(column.glyph),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(column.title.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .min_w(px(22.))
                        .h(px(18.))
                        .px_1p5()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .font_family(mono_font.clone())
                        .text_size(px(10.5))
                        .text_color(palette.text_secondary)
                        .child(format!("{count}")),
                ),
        )
        .child(card_list)
}

#[allow(clippy::too_many_arguments)]
fn render_board_card(
    app: &BeadboardApp,
    key: &BeadKey,
    column: &BoardColumn,
    card_idx: usize,
    is_all_projects: bool,
    palette: &BeadPalette,
    mono_font: &SharedString,
    now: chrono::DateTime<Utc>,
    cx: &mut Context<BeadboardApp>,
) -> Option<gpui_kit::AnyElement> {
    let bead = app.store.get_bead(key)?;
    let computed = app.store.get_computed(key)?;

    let is_selected = app.selected_bead.as_ref() == Some(key);
    let is_pending = app.board_state.pending_keys.contains(key);
    let is_dragging_this =
        cx.has_active_drag() && app.board_state.dragged_card.as_ref() == Some(key);
    let is_recently_unblocked = app.store.recently_unblocked().get(key).is_some_and(|ts| {
        now.signed_duration_since(*ts).num_milliseconds() <= UNBLOCK_HIGHLIGHT_MS
    });

    let category = app
        .store
        .index()
        .status_category(&key.project_id, &bead.status);
    let is_closed = computed.is_closed;
    let is_blocked = computed.is_blocked;
    let needs_you = computed.needs_you;
    let status_style = palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
    let glyph_color = if is_closed {
        status_style.glyph_color.alpha(0.75)
    } else {
        status_style.glyph_color
    };

    let priority_style = palette.priority_style(bead.priority, is_closed);
    let project_dot = is_all_projects
        .then(|| project_dot_color(app, &key.project_id, palette))
        .flatten();

    let is_human = is_human_bead(bead, &app.config);
    let origin_badge = if is_human { "👤" } else { "🤖" };
    let origin_tooltip = if is_human {
        SharedString::new_static("Human")
    } else {
        SharedString::new_static("Agent")
    };

    let issue_type_chip = bead
        .issue_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // Show a compact custom status chip when a custom-status bead is grouped into a canonical column.
    let show_custom_status_chip = !column.is_custom && !is_canonical_status_name(&bead.status);
    let custom_status_label = show_custom_status_chip.then(|| format_status_label(&bead.status));

    let blocker_count = computed.unmet_blockers.len();
    let blocker_tooltip: Option<SharedString> =
        (blocker_count > 0).then(|| format_blocker_tooltip(&computed.unmet_blockers, app).into());
    let blocker_chip_label = if blocker_count == 1 {
        "⊘ 1 blocker".to_owned()
    } else {
        format!("⊘ {blocker_count} blockers")
    };

    let dep_count = bead.dependencies.len();
    let comment_count = bead.comment_count;
    let relative_age = format_relative_age(&bead.updated_at, now);

    let card_bg = if is_selected {
        palette.bg_selected
    } else if is_recently_unblocked {
        palette.unblock_flash
    } else {
        palette.bg_surface
    };

    let card_border = if is_selected {
        palette.accent_primary
    } else {
        palette.border_subtle
    };

    let hover_border = if is_selected {
        palette.accent_primary
    } else {
        palette.border_strong
    };

    let title_color = if is_closed {
        palette.text_secondary
    } else {
        palette.text_primary
    };

    let card_dom_id: SharedString = format!("board-card-{}-{card_idx}", column.id).into();
    let blocker_dom_id: SharedString = format!("board-blocker-{}-{card_idx}", column.id).into();
    let origin_dom_id: SharedString = format!("board-origin-{}-{card_idx}", column.id).into();
    let click_key = key.clone();
    let weak_app = cx.entity().downgrade();
    let drag_payload = DraggedBoardCard {
        key: key.clone(),
        title: bead.title.clone(),
        source_column: column.id.clone(),
    };
    let blocker_style = palette.status_style("blocked", None, true, false);
    let bead_id = bead.id.clone();
    let bead_title = bead.title.clone();

    let el = div()
        .id(card_dom_id)
        .w_full()
        .flex()
        .flex_none()
        .flex_row()
        .rounded(px(6.))
        .bg(card_bg)
        .border_1()
        .border_color(if is_dragging_this {
            palette.accent_primary.alpha(0.55)
        } else {
            card_border
        })
        .when(is_dragging_this, |this| this.border_dashed().opacity(0.45))
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.border_color(hover_border))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_bead(Some(click_key.clone()), cx);
        }))
        .on_drag(drag_payload, move |card, _offset, _window, cx| {
            let _ = weak_app.update(cx, |this, cx| {
                this.board_state.dragged_card = Some(card.key.clone());
                cx.notify();
            });
            cx.new(|_| card.clone())
        })
        // Crisp 2px amber left accent border for blocked cards
        .when(is_blocked, |this| {
            this.child(div().flex_none().w(px(2.)).bg(palette.warning_accent))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .p_2p5()
                .flex()
                .flex_col()
                .gap_1p5()
                // Row 1: status glyph, project dot, monospace ID, pending spinner, origin badge
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.5))
                                        .text_color(glyph_color)
                                        .child(status_style.glyph),
                                )
                                .when_some(project_dot, |this, dot| {
                                    this.child(
                                        div().flex_none().size(px(6.)).rounded_full().bg(dot),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(mono_font.clone())
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(bead_id),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .when(is_pending, |this| {
                                    this.child(
                                        Icon::new(IconName::LoaderCircle)
                                            .size(px(10.))
                                            .text_color(palette.accent_primary),
                                    )
                                })
                                .child(
                                    div()
                                        .id(origin_dom_id)
                                        .text_size(px(10.5))
                                        .text_color(palette.text_muted)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(origin_tooltip.clone()).build(window, cx)
                                        })
                                        .child(origin_badge),
                                ),
                        ),
                )
                // Row 2: wrapped title (matches Focus view; avoids GPUI line_clamp height clipping)
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(17.))
                        .text_color(title_color)
                        .child(bead_title),
                )
                // Row 3: priority pill, type chip, optional custom status chip, blocker chip
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        // Priority pill (ghosted when closed)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(16.))
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(priority_style.bg)
                                .border_1()
                                .border_color(priority_style.border)
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(priority_style.text)
                                .child(priority_style.label),
                        )
                        // Type chip
                        .when_some(issue_type_chip, |this, issue_type| {
                            this.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .h(px(16.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(10.))
                                    .text_color(palette.text_secondary)
                                    .child(issue_type),
                            )
                        })
                        // Custom status chip when grouped in canonical column
                        .when_some(custom_status_label, |this, label| {
                            this.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .h(px(16.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(status_style.pill_bg)
                                    .border_1()
                                    .border_color(status_style.pill_border)
                                    .text_size(px(10.))
                                    .text_color(status_style.pill_text)
                                    .child(format!("◈ {label}")),
                            )
                        })
                        // Honest blocker chip with tooltip listing blocking bead IDs & titles
                        .when_some(blocker_tooltip, |this, tip| {
                            this.child(
                                div()
                                    .id(blocker_dom_id)
                                    .flex()
                                    .items_center()
                                    .h(px(16.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(blocker_style.pill_bg)
                                    .border_1()
                                    .border_color(blocker_style.pill_border)
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(blocker_style.pill_text)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .child(blocker_chip_label),
                            )
                        }),
                )
                // Row 4: compact footer metadata (dep count, comment count, relative age)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .pt_0p5()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .when(dep_count > 0, |this| {
                                    this.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_0p5()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(if blocker_count > 0 {
                                                palette.warning_accent
                                            } else {
                                                palette.text_muted
                                            })
                                            .child(
                                                Icon::new(IconName::Link2)
                                                    .size(px(10.5))
                                                    .text_color(if blocker_count > 0 {
                                                        palette.warning_accent
                                                    } else {
                                                        palette.text_muted
                                                    }),
                                            )
                                            .child(format!("{dep_count}")),
                                    )
                                })
                                .when(comment_count > 0, |this| {
                                    this.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_0p5()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(palette.text_muted)
                                            .child(
                                                Icon::new(IconName::MessageSquare)
                                                    .size(px(10.5))
                                                    .text_color(palette.text_muted),
                                            )
                                            .child(format!("{comment_count}")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family(mono_font.clone())
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child(relative_age),
                        ),
                ),
        )
        .into_any_element();

    Some(el)
}

fn handle_board_drop(
    app: &mut BeadboardApp,
    dragged: &DraggedBoardCard,
    target_column: &BoardColumn,
    cx: &mut Context<BeadboardApp>,
) {
    app.board_state.dragged_card = None;
    let key = dragged.key.clone();

    if app.board_state.pending_keys.contains(&key) {
        return;
    }

    let Some(computed) = app.store.get_computed(&key).cloned() else {
        return;
    };

    match validate_board_drop(&key, &dragged.source_column, target_column, &computed) {
        BoardDropValidation::Allow(BoardDropAction::NoOp) => {
            cx.notify();
        }
        BoardDropValidation::RejectBlocked { message } => {
            app.push_toast(ToastLevel::Warning, message, None, cx);
            cx.notify();
        }
        BoardDropValidation::Allow(action) => {
            let Some(project_cfg) = app.config.project_by_id(&key.project_id).cloned() else {
                app.push_toast(
                    ToastLevel::Error,
                    format!("Project {} is not configured", key.project_id),
                    None,
                    cx,
                );
                return;
            };

            app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
            let Some(actor) = app.actors.get(&key.project_id) else {
                app.push_toast(
                    ToastLevel::Error,
                    format!("No actor available for {}", project_cfg.name),
                    None,
                    cx,
                );
                return;
            };

            let target_title = target_column.title.clone();
            let fut: Pin<Box<dyn std::future::Future<Output = Result<(), BdError>> + Send>> =
                match action {
                    BoardDropAction::Close => Box::pin(actor.close(&key.id, None)),
                    BoardDropAction::Reopen => Box::pin(actor.reopen(&key.id)),
                    BoardDropAction::UpdateStatus(status) => {
                        Box::pin(actor.update(&key.id, UpdateBeadInput::new().status(status)))
                    }
                    BoardDropAction::NoOp => return,
                };

            // Optimistic UI move immediately before CLI completes.
            app.board_state
                .optimistic_overrides
                .insert(key.clone(), target_column.id.clone());
            app.board_state.pending_keys.insert(key.clone());
            cx.notify();

            cx.spawn(async move |this, cx| {
                let res = fut.await;
                let _ = this.update(cx, |app, cx| {
                    app.board_state.optimistic_overrides.remove(&key);
                    app.board_state.pending_keys.remove(&key);
                    match res {
                        Ok(()) => {
                            app.refresh_project(key.project_id.clone(), cx);
                            app.push_toast(
                                ToastLevel::Success,
                                format!("Moved {} to {target_title}", key.id),
                                None,
                                cx,
                            );
                        }
                        Err(err) => {
                            app.push_toast(
                                ToastLevel::Error,
                                format!("Failed to move {} to {target_title}: {err}", key.id),
                                None,
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

fn collect_custom_statuses(
    project_scope: &ProjectScope,
    statuses_by_project: &HashMap<String, Vec<StatusDef>>,
    show_custom_columns_all_projects: bool,
) -> Vec<StatusDef> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    match project_scope {
        ProjectScope::SingleProject(pid) => {
            if let Some(defs) = statuses_by_project.get(pid) {
                for def in defs {
                    let norm = def.name.trim().to_ascii_lowercase();
                    if !norm.is_empty() && !is_canonical_status_name(&norm) && seen.insert(norm) {
                        out.push(def.clone());
                    }
                }
            }
        }
        ProjectScope::AllProjects => {
            if !show_custom_columns_all_projects {
                return out;
            }
            let mut project_ids: Vec<&String> = statuses_by_project.keys().collect();
            project_ids.sort();
            for pid in project_ids {
                if let Some(defs) = statuses_by_project.get(pid) {
                    for def in defs {
                        let norm = def.name.trim().to_ascii_lowercase();
                        if !norm.is_empty() && !is_canonical_status_name(&norm) && seen.insert(norm)
                        {
                            out.push(def.clone());
                        }
                    }
                }
            }
        }
    }

    out
}

fn is_canonical_status_name(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "open"
            | "ready"
            | "in_progress"
            | "in-progress"
            | "hooked"
            | "blocked"
            | "deferred"
            | "backlog"
            | "closed"
            | "tombstone"
    )
}

fn canonical_column_for_status(_lower: &str, category: StatusCategory) -> &'static str {
    match category {
        StatusCategory::Frozen => COL_BACKLOG,
        StatusCategory::Active => COL_READY,
        StatusCategory::Wip => COL_IN_PROGRESS,
        StatusCategory::Done => COL_DONE,
    }
}

fn column_header_style(column: &BoardColumn, palette: &BeadPalette) -> StatusStyle {
    match column.kind {
        BoardColumnKind::Backlog => {
            palette.status_style("deferred", Some(StatusCategory::Frozen), false, false)
        }
        BoardColumnKind::Ready => {
            palette.status_style("open", Some(StatusCategory::Active), false, false)
        }
        BoardColumnKind::InProgress => {
            palette.status_style("in_progress", Some(StatusCategory::Wip), false, false)
        }
        BoardColumnKind::Blocked => palette.status_style("blocked", None, true, false),
        BoardColumnKind::Done => {
            palette.status_style("closed", Some(StatusCategory::Done), false, false)
        }
        BoardColumnKind::Custom(cat) => palette.status_style(&column.id, Some(cat), false, false),
    }
}

fn project_dot_color(app: &BeadboardApp, project_id: &str, palette: &BeadPalette) -> Option<Hsla> {
    let project = app.config.project_by_id(project_id)?;
    let (dot, _tint) = palette.project_color(project.color);
    Some(dot)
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

fn format_blocker_tooltip(blockers: &[BeadKey], app: &BeadboardApp) -> String {
    let mut lines = Vec::with_capacity(blockers.len() + 1);
    lines.push(if blockers.len() == 1 {
        "Blocked by:".to_owned()
    } else {
        format!("Blocked by {} issues:", blockers.len())
    });
    for key in blockers.iter().take(6) {
        if let Some(b) = app.store.get_bead(key) {
            lines.push(format!("• {} — {}", key.id, b.title));
        } else {
            lines.push(format!("• {}", key.id));
        }
    }
    if blockers.len() > 6 {
        lines.push(format!("…and {} more", blockers.len() - 6));
    }
    lines.join("\n")
}

fn format_status_label(status: &str) -> String {
    let trimmed = status.trim();
    if trimmed.is_empty() {
        return "Custom".to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    for (idx, part) in trimmed
        .split(['_', '-'])
        .filter(|p| !p.is_empty())
        .enumerate()
    {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Custom".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_def(name: &str, category: StatusCategory, is_custom: bool) -> StatusDef {
        StatusDef {
            name: name.to_owned(),
            category,
            is_custom,
        }
    }

    fn make_bead(id: &str, status: &str) -> Bead {
        Bead {
            id: id.to_owned(),
            title: format!("Bead {id}"),
            status: status.to_owned(),
            ..Default::default()
        }
    }

    fn sample_statuses() -> HashMap<String, Vec<StatusDef>> {
        let mut map = HashMap::new();
        map.insert(
            "alpha".to_owned(),
            vec![
                status_def("open", StatusCategory::Active, false),
                status_def("triage", StatusCategory::Active, true),
                status_def("in_progress", StatusCategory::Wip, false),
                status_def("review", StatusCategory::Wip, true),
                status_def("on_hold", StatusCategory::Frozen, true),
                status_def("verified", StatusCategory::Done, true),
                status_def("closed", StatusCategory::Done, false),
            ],
        );
        map.insert(
            "beta".to_owned(),
            vec![
                status_def("review", StatusCategory::Wip, true),
                status_def("qa", StatusCategory::Wip, true),
            ],
        );
        map
    }

    #[test]
    fn build_board_columns_single_project_inserts_custom_statuses_in_slots() {
        let statuses = sample_statuses();
        let cols = build_board_columns(
            &ProjectScope::SingleProject("alpha".to_owned()),
            &statuses,
            false,
            false,
        );
        let ids: Vec<&str> = cols.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "backlog",
                "on_hold",
                "ready",
                "triage",
                "in_progress",
                "review",
                "blocked",
                "verified",
                "done",
            ]
        );
        assert_eq!(cols[1].glyph, "◈");
        assert_eq!(cols[1].title, "On Hold");
        assert_eq!(cols[3].glyph, "◈");
        assert_eq!(cols[5].glyph, "◈");
        assert_eq!(cols[7].glyph, "◈");
    }

    #[test]
    fn build_board_columns_all_projects_groups_or_expands_custom_statuses() {
        let statuses = sample_statuses();

        let grouped = build_board_columns(&ProjectScope::AllProjects, &statuses, false, false);
        let grouped_ids: Vec<&str> = grouped.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            grouped_ids,
            vec!["backlog", "ready", "in_progress", "blocked", "done"]
        );

        let expanded = build_board_columns(&ProjectScope::AllProjects, &statuses, true, false);
        let expanded_ids: Vec<&str> = expanded.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            expanded_ids,
            vec![
                "backlog",
                "on_hold",
                "ready",
                "triage",
                "in_progress",
                "review",
                "qa",
                "blocked",
                "verified",
                "done",
            ]
        );

        let hidden_closed = build_board_columns(&ProjectScope::AllProjects, &statuses, true, true);
        let hidden_ids: Vec<&str> = hidden_closed.iter().map(|c| c.id.as_str()).collect();
        assert!(!hidden_ids.contains(&"done"));
        assert!(!hidden_ids.contains(&"verified"));
    }

    #[test]
    fn classify_bead_column_covers_all_statuses_and_override_precedence() {
        let statuses = sample_statuses();
        let single_cols = build_board_columns(
            &ProjectScope::SingleProject("alpha".to_owned()),
            &statuses,
            false,
            false,
        );
        let grouped_cols = build_board_columns(&ProjectScope::AllProjects, &statuses, false, false);

        // Backlog
        assert_eq!(
            classify_bead_column(
                &make_bead("A-1", "deferred"),
                &ComputedBeadState::default(),
                StatusCategory::Frozen,
                &single_cols,
                None,
            ),
            COL_BACKLOG
        );

        // Ready (open & unblocked)
        assert_eq!(
            classify_bead_column(
                &make_bead("A-2", "open"),
                &ComputedBeadState {
                    is_ready: true,
                    ..Default::default()
                },
                StatusCategory::Active,
                &single_cols,
                None,
            ),
            COL_READY
        );

        // In Progress & hooked
        assert_eq!(
            classify_bead_column(
                &make_bead("A-3", "in_progress"),
                &ComputedBeadState::default(),
                StatusCategory::Wip,
                &single_cols,
                None,
            ),
            COL_IN_PROGRESS
        );
        assert_eq!(
            classify_bead_column(
                &make_bead("A-4", "hooked"),
                &ComputedBeadState::default(),
                StatusCategory::Wip,
                &single_cols,
                None,
            ),
            COL_IN_PROGRESS
        );

        // Blocked by status
        assert_eq!(
            classify_bead_column(
                &make_bead("A-5", "blocked"),
                &ComputedBeadState {
                    is_blocked: true,
                    ..Default::default()
                },
                StatusCategory::Wip,
                &single_cols,
                None,
            ),
            COL_BLOCKED
        );

        // Blocked by unmet dependency while open
        assert_eq!(
            classify_bead_column(
                &make_bead("A-6", "open"),
                &ComputedBeadState {
                    is_blocked: true,
                    unmet_blockers: vec![BeadKey::new("alpha", "A-1")],
                    ..Default::default()
                },
                StatusCategory::Active,
                &single_cols,
                None,
            ),
            COL_BLOCKED
        );

        // Done
        assert_eq!(
            classify_bead_column(
                &make_bead("A-7", "closed"),
                &ComputedBeadState {
                    is_closed: true,
                    ..Default::default()
                },
                StatusCategory::Done,
                &single_cols,
                None,
            ),
            COL_DONE
        );

        // Custom status expanded (single project) vs grouped (all projects)
        assert_eq!(
            classify_bead_column(
                &make_bead("A-8", "review"),
                &ComputedBeadState::default(),
                StatusCategory::Wip,
                &single_cols,
                None,
            ),
            "review"
        );
        assert_eq!(
            classify_bead_column(
                &make_bead("A-8", "review"),
                &ComputedBeadState::default(),
                StatusCategory::Wip,
                &grouped_cols,
                None,
            ),
            COL_IN_PROGRESS
        );

        // Optimistic override takes precedence over current status and unmet blocker
        assert_eq!(
            classify_bead_column(
                &make_bead("A-9", "open"),
                &ComputedBeadState {
                    is_blocked: true,
                    unmet_blockers: vec![BeadKey::new("alpha", "A-1")],
                    ..Default::default()
                },
                StatusCategory::Active,
                &single_cols,
                Some("in_progress"),
            ),
            COL_IN_PROGRESS
        );
        assert_eq!(
            classify_bead_column(
                &make_bead("A-10", "in_progress"),
                &ComputedBeadState::default(),
                StatusCategory::Wip,
                &single_cols,
                Some("review"),
            ),
            "review"
        );
        assert_eq!(
            classify_bead_column(
                &make_bead("A-11", "open"),
                &ComputedBeadState::default(),
                StatusCategory::Active,
                &single_cols,
                Some("done"),
            ),
            COL_DONE
        );
    }

    #[test]
    fn validate_board_drop_allows_valid_moves_and_rejects_blocked_to_ready() {
        let statuses = sample_statuses();
        let cols = build_board_columns(
            &ProjectScope::SingleProject("alpha".to_owned()),
            &statuses,
            false,
            false,
        );
        let find_col = |id: &str| cols.iter().find(|c| c.id == id).unwrap();
        let key = BeadKey::new("alpha", "A-10");

        // Dependency-blocked bead dropped into Ready -> rejected with blocker IDs
        let dep_blocked = ComputedBeadState {
            is_blocked: true,
            unmet_blockers: vec![BeadKey::new("alpha", "A-1"), BeadKey::new("alpha", "A-2")],
            ..Default::default()
        };
        assert_eq!(
            validate_board_drop(&key, COL_BLOCKED, find_col(COL_READY), &dep_blocked),
            BoardDropValidation::RejectBlocked {
                message: "A-10 is still blocked by A-1, A-2 — resolve or unlink blockers first."
                    .to_owned(),
            }
        );

        // Same-column drop -> NoOp
        assert_eq!(
            validate_board_drop(&key, COL_READY, find_col(COL_READY), &dep_blocked),
            BoardDropValidation::Allow(BoardDropAction::NoOp)
        );

        // Valid moves
        let unblocked = ComputedBeadState::default();
        assert_eq!(
            validate_board_drop(&key, COL_READY, find_col(COL_BACKLOG), &unblocked),
            BoardDropValidation::Allow(BoardDropAction::UpdateStatus("deferred".to_owned()))
        );
        assert_eq!(
            validate_board_drop(&key, COL_READY, find_col(COL_IN_PROGRESS), &unblocked),
            BoardDropValidation::Allow(BoardDropAction::UpdateStatus("in_progress".to_owned()))
        );
        assert_eq!(
            validate_board_drop(&key, COL_READY, find_col(COL_BLOCKED), &unblocked),
            BoardDropValidation::Allow(BoardDropAction::UpdateStatus("blocked".to_owned()))
        );
        assert_eq!(
            validate_board_drop(&key, COL_READY, find_col(COL_DONE), &unblocked),
            BoardDropValidation::Allow(BoardDropAction::Close)
        );
        assert_eq!(
            validate_board_drop(&key, COL_IN_PROGRESS, find_col("review"), &unblocked),
            BoardDropValidation::Allow(BoardDropAction::UpdateStatus("review".to_owned()))
        );

        // Moving closed bead to Ready -> Reopen
        let closed = ComputedBeadState {
            is_closed: true,
            ..Default::default()
        };
        assert_eq!(
            validate_board_drop(&key, COL_DONE, find_col(COL_READY), &closed),
            BoardDropValidation::Allow(BoardDropAction::Reopen)
        );
    }
}
