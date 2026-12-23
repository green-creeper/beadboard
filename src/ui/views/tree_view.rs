//! View 1: Virtualized hierarchical Tree List view with subtree drill-down,
//! multi-select, and floating bulk action bar.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use chrono::{DateTime, Utc};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::{
    ClipboardItem, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::beads::types::{Bead, BeadKey, UpdateBeadInput};
use crate::store::{FlatTreeRow, ProjectScope, format_relative_age};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::{ActivePane, ToastLevel};
use crate::ui::theme::BeadPalette;

const TREE_ROW_HEIGHT: f32 = 28.0;
const INDENT_STEP_WIDTH: f32 = 14.0;
const CHEVRON_SLOT_WIDTH: f32 = 16.0;
const UNBLOCK_HIGHLIGHT_MS: i64 = 600;

/// Render the virtualized Hierarchical Tree List view (View 1).
pub fn render_tree_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let rows = Rc::new(app.store.index().build_tree_rows(
        &app.filter,
        app.sort,
        &app.expanded_nodes,
        &app.config,
    ));
    let drill_root = app.filter.epic_subtree_root.clone();
    let multi_count = app.multi_selected.len();
    let has_projects = !app.config.projects.is_empty();
    let scoped_total = scoped_issue_count(app);
    let filter_active = app.filter.is_active();
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

    div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .bg(palette.bg_canvas)
        .when_some(drill_root, |this, root_key| {
            this.child(render_subtree_breadcrumb(
                app, &root_key, palette, &mono_font, cx,
            ))
        })
        .child(if !has_projects {
            render_no_projects_state(palette).into_any_element()
        } else if scoped_total == 0 {
            render_no_issues_state(palette).into_any_element()
        } else if rows.is_empty() {
            render_no_matches_state(palette, filter_active, cx).into_any_element()
        } else {
            let list_rows = Rc::clone(&rows);
            let row_count = list_rows.len();
            let list = uniform_list(
                "tree-issue-list",
                row_count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let row_palette = BeadPalette::from_app(cx);
                    let row_mono = GpuiTheme::global(cx).mono_font_family.clone();
                    let now = Utc::now();
                    let show_project_dot = matches!(this.project_scope, ProjectScope::AllProjects);
                    let mut rendered = Vec::with_capacity(range.len());

                    for row_idx in range {
                        let Some(row) = list_rows.get(row_idx) else {
                            continue;
                        };
                        let ctx = RowRenderContext {
                            row_idx,
                            row,
                            all_rows: &list_rows,
                            palette: &row_palette,
                            mono_font: &row_mono,
                            show_project_dot,
                            now,
                        };
                        if let Some(el) = render_tree_row(this, ctx, cx) {
                            rendered.push(el);
                        }
                    }

                    rendered
                }),
            )
            .size_full();

            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(list)
                .into_any_element()
        })
        .when(multi_count > 0, |this| {
            this.child(render_bulk_action_bar(
                multi_count,
                Rc::clone(&rows),
                palette,
                cx,
            ))
        })
}

struct RowRenderContext<'a> {
    row_idx: usize,
    row: &'a FlatTreeRow,
    all_rows: &'a Rc<Vec<FlatTreeRow>>,
    palette: &'a BeadPalette,
    mono_font: &'a gpui_kit::SharedString,
    show_project_dot: bool,
    now: DateTime<Utc>,
}

fn render_subtree_breadcrumb(
    app: &BeadboardApp,
    root_key: &BeadKey,
    palette: &BeadPalette,
    mono_font: &gpui_kit::SharedString,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let epic = app.store.get_bead(root_key);
    let epic_title = epic
        .map(|b| b.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Epic".to_owned());
    let progress = app
        .store
        .get_computed(root_key)
        .and_then(|c| c.epic_progress);
    let show_dot = matches!(app.project_scope, ProjectScope::AllProjects);
    let project_dot = show_dot
        .then(|| project_dot_color(app, &root_key.project_id, palette))
        .flatten();
    let root_id = root_key.id.clone();

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .h(px(28.))
        .px_3()
        .gap_2()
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
                        .id("tree-exit-subtree")
                        .flex()
                        .flex_row()
                        .items_center()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_primary)
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.bg_surface_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filter.epic_subtree_root = None;
                            cx.notify();
                        }))
                        .child("← All Issues"),
                )
                .child(div().text_xs().text_color(palette.text_muted).child("/"))
                .when_some(project_dot, |this, dot| {
                    this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                })
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(root_id),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(epic_title),
                ),
        )
        .when_some(progress, |this, (closed, total)| {
            this.child(
                div()
                    .flex_none()
                    .h(px(18.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(palette.border_subtle)
                    .bg(palette.bg_surface)
                    .font_family(mono_font.clone())
                    .text_size(px(10.5))
                    .text_color(palette.text_secondary)
                    .child(format!("{closed}/{total}")),
            )
        })
}

fn render_tree_row(
    app: &BeadboardApp,
    ctx: RowRenderContext<'_>,
    cx: &mut Context<BeadboardApp>,
) -> Option<gpui_kit::AnyElement> {
    let key = &ctx.row.key;
    let bead = app.store.get_bead(key)?;
    let computed = app.store.get_computed(key);
    let palette = ctx.palette;

    let is_selected = app.selected_bead.as_ref() == Some(key);
    let is_multi = app.multi_selected.contains(key);
    let is_recently_unblocked = app.store.recently_unblocked().get(key).is_some_and(|ts| {
        ctx.now.signed_duration_since(*ts).num_milliseconds() <= UNBLOCK_HIGHLIGHT_MS
    });

    let category = app
        .store
        .index()
        .status_category(&key.project_id, &bead.status);
    let is_closed = computed.is_some_and(|c| c.is_closed);
    let is_blocked = computed.is_some_and(|c| c.is_blocked);
    let needs_you = computed.is_some_and(|c| c.needs_you);
    let status_style = palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
    let status_glyph_color = if is_closed {
        status_style.glyph_color.alpha(0.75)
    } else {
        status_style.glyph_color
    };

    let priority_style = palette.priority_style(bead.priority, is_closed);
    let project_dot = ctx
        .show_project_dot
        .then(|| project_dot_color(app, &key.project_id, palette))
        .flatten();

    let unmet_blockers = computed.map_or(0, |c| c.unmet_blockers.len());
    let dep_count = bead.dependencies.len();
    let show_dep_badge = unmet_blockers > 0 || dep_count > 0;
    let dep_badge_color = if unmet_blockers > 0 {
        palette.warning_accent
    } else {
        palette.text_muted
    };
    let dep_badge_count = if unmet_blockers > 0 {
        unmet_blockers
    } else {
        dep_count
    };

    let epic_progress = computed.and_then(|c| c.epic_progress);
    let relative_age = format_relative_age(&bead.updated_at, ctx.now);

    let rail_color = if is_selected {
        palette.accent_primary
    } else if is_multi {
        palette.accent_primary.alpha(0.55)
    } else {
        Hsla::transparent_black()
    };

    let row_bg = if is_selected {
        palette.bg_selected
    } else if is_multi {
        palette
            .accent_primary
            .alpha(if palette.is_dark { 0.14 } else { 0.08 })
    } else if is_recently_unblocked {
        palette.unblock_flash
    } else {
        palette.bg_canvas
    };

    let hover_bg = if is_selected {
        palette.bg_selected
    } else if is_multi {
        palette
            .accent_primary
            .alpha(if palette.is_dark { 0.20 } else { 0.12 })
    } else {
        palette.bg_surface_hover
    };

    let title_color = if is_closed {
        palette.text_secondary
    } else {
        palette.text_primary
    };

    let row_idx = ctx.row_idx;
    let click_key = key.clone();
    let toggle_key = key.clone();
    let drill_key = key.clone();
    let rows_for_click = Rc::clone(ctx.all_rows);
    let continuations = ctx.row.ancestor_continuations.clone();
    let has_children = ctx.row.has_children;
    let is_expanded = ctx.row.is_expanded;
    let mono_font = ctx.mono_font.clone();
    let border_subtle = palette.border_subtle;
    let text_muted = palette.text_muted;
    let text_secondary = palette.text_secondary;
    let accent_primary = palette.accent_primary;
    let bg_sidebar = palette.bg_sidebar;
    let bg_selected = palette.bg_selected;
    let bg_surface_hover = palette.bg_surface_hover;
    let bead_id = bead.id.clone();
    let bead_title = bead.title.clone();

    let el = div()
        .id(("tree-row", row_idx))
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(TREE_ROW_HEIGHT))
        .pr_3()
        .bg(row_bg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(
            cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                let modifiers = event.modifiers();
                this.focus_handle.focus(window, cx);
                this.sync_text_input_focused(window, cx);
                this.set_active_pane(ActivePane::MainView, cx);

                if modifiers.shift {
                    let range_keys = compute_shift_range(
                        &rows_for_click,
                        this.selected_bead.as_ref(),
                        &click_key,
                    );
                    this.multi_selected = range_keys.into_iter().collect();
                    if this.selected_bead.is_none() {
                        this.selected_bead = Some(click_key.clone());
                    }
                    cx.notify();
                } else if modifiers.platform || modifiers.control {
                    if !this.multi_selected.remove(&click_key) {
                        this.multi_selected.insert(click_key.clone());
                    }
                    if this.selected_bead.is_none() {
                        this.selected_bead = Some(click_key.clone());
                    }
                    cx.notify();
                } else {
                    this.multi_selected.clear();
                    this.select_bead(Some(click_key.clone()), cx);
                }
            }),
        )
        // 2px selection rail
        .child(div().flex_none().w(px(2.)).h_full().bg(rail_color))
        // Leading spacer
        .child(div().flex_none().w(px(6.)))
        // Indentation guides per ancestor continuation
        .children(continuations.into_iter().map(move |continues| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .w(px(INDENT_STEP_WIDTH))
                .h_full()
                .when(continues, |this| {
                    this.child(div().w(px(1.)).h_full().bg(border_subtle))
                })
        }))
        // Expand/collapse chevron slot
        .child(if has_children {
            div()
                .id(("tree-chevron", row_idx))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .w(px(CHEVRON_SLOT_WIDTH))
                .h(px(20.))
                .rounded(px(3.))
                .text_size(px(10.))
                .text_color(text_muted)
                .hover(move |s| s.bg(bg_surface_hover).text_color(title_color))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !this.expanded_nodes.remove(&toggle_key) {
                        this.expanded_nodes.insert(toggle_key.clone());
                    }
                    cx.notify();
                }))
                .child(if is_expanded { "▾" } else { "▸" })
                .into_any_element()
        } else {
            div()
                .flex_none()
                .w(px(CHEVRON_SLOT_WIDTH))
                .into_any_element()
        })
        // Main row content
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                // Shape-first status glyph
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .w(px(14.))
                        .text_size(px(12.))
                        .text_color(status_glyph_color)
                        .child(status_style.glyph),
                )
                // Project color dot (All Projects mode only)
                .when_some(project_dot, |this, dot| {
                    this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                })
                // Tabular monospace bead ID
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(text_muted)
                        .child(bead_id),
                )
                // Priority pill (ghosted when closed)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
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
                // Issue title
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(title_color)
                        .child(bead_title),
                ),
        )
        // Right metadata group
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .gap_1p5()
                .pl_2()
                // Dependency link icon / count
                .when(show_dep_badge, |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_0p5()
                            .font_family(mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(dep_badge_color)
                            .child(
                                gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Link2)
                                    .size(px(11.))
                                    .text_color(dep_badge_color),
                            )
                            .child(format!("{dep_badge_count}")),
                    )
                })
                // Clickable epic progress chip -> activates subtree drill-down
                .when_some(epic_progress, |this, (closed, total)| {
                    this.child(
                        div()
                            .id(("tree-epic-progress", row_idx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(17.))
                            .px(px(5.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(border_subtle)
                            .bg(bg_sidebar)
                            .font_family(mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(text_secondary)
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(bg_selected)
                                    .border_color(accent_primary)
                                    .text_color(accent_primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.filter.epic_subtree_root = Some(drill_key.clone());
                                cx.notify();
                            }))
                            .child(format!("{closed}/{total}")),
                    )
                })
                // Right-aligned relative age
                .child(
                    div()
                        .flex_none()
                        .w(px(54.))
                        .text_right()
                        .font_family(mono_font)
                        .text_size(px(11.))
                        .text_color(text_muted)
                        .child(relative_age),
                ),
        )
        .into_any_element();

    Some(el)
}

fn render_bulk_action_bar(
    selected_count: usize,
    rows: Rc<Vec<FlatTreeRow>>,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let divider = |color: Hsla| div().flex_none().w(px(1.)).h(px(16.)).bg(color);
    let border_subtle = palette.border_subtle;

    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_3()
        .flex()
        .justify_center()
        .px_3()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .rounded(px(10.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_strong)
                .shadow_md()
                .child(
                    div()
                        .flex_none()
                        .pr_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(format!("{selected_count} selected")),
                )
                .child(divider(border_subtle))
                .child(bulk_status_button(
                    "bulk-in-progress",
                    "In Progress",
                    "in_progress",
                    cx,
                ))
                .child(bulk_status_button("bulk-open", "Open", "open", cx))
                .child(bulk_status_button("bulk-closed", "Closed", "closed", cx))
                .child(divider(border_subtle))
                .child(bulk_priority_button("bulk-p0", "P0", 0, cx))
                .child(bulk_priority_button("bulk-p1", "P1", 1, cx))
                .child(bulk_priority_button("bulk-p2", "P2", 2, cx))
                .child(divider(border_subtle))
                .child(
                    Button::new("bulk-copy-md")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label("Copy Markdown")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ordered = ordered_selected_keys(&rows, &this.multi_selected);
                            let items: Vec<(BeadKey, &Bead, bool)> = ordered
                                .into_iter()
                                .filter_map(|key| {
                                    let bead = this.store.get_bead(&key)?;
                                    let is_closed =
                                        this.store.get_computed(&key).is_some_and(|c| c.is_closed);
                                    Some((key, bead, is_closed))
                                })
                                .collect();
                            let count = items.len();
                            let markdown = format_selected_as_markdown(&items);
                            cx.write_to_clipboard(ClipboardItem::new_string(markdown));
                            this.push_toast(
                                ToastLevel::Success,
                                format!("Copied {count} issue(s) as Markdown"),
                                None,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("bulk-clear")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label("Clear (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.multi_selected.clear();
                            cx.notify();
                        })),
                ),
        )
}

fn bulk_status_button(
    id: &'static str,
    label: &'static str,
    target_status: &'static str,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    Button::new(id)
        .ghost()
        .xsmall()
        .compact()
        .label(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            apply_bulk_status(this, target_status, label, cx);
        }))
}

fn bulk_priority_button(
    id: &'static str,
    label: &'static str,
    priority: u8,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    Button::new(id)
        .ghost()
        .xsmall()
        .compact()
        .label(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            apply_bulk_priority(this, priority, cx);
        }))
}

fn apply_bulk_status(
    app: &mut BeadboardApp,
    target_status: &'static str,
    label: &'static str,
    cx: &mut Context<BeadboardApp>,
) {
    let grouped = group_selected_by_project(app);
    if grouped.is_empty() {
        return;
    }

    let total: usize = grouped.values().map(Vec::len).sum();
    for (project_id, keys) in grouped {
        let Some(project_cfg) = app.config.project_by_id(&project_id).cloned() else {
            app.push_toast(
                ToastLevel::Error,
                format!("Project '{project_id}' is not configured"),
                None,
                cx,
            );
            continue;
        };
        app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = app.actors.get(&project_id) else {
            continue;
        };

        let mut futures = Vec::with_capacity(keys.len());
        for key in keys {
            let is_closed = app.store.get_computed(&key).is_some_and(|c| c.is_closed);
            let fut: smol::future::Boxed<Result<(), crate::beads::types::BdError>> =
                if target_status == "closed" {
                    Box::pin(actor.close(&key.id, None))
                } else if target_status == "open" && is_closed {
                    Box::pin(actor.reopen(&key.id))
                } else {
                    Box::pin(actor.update(&key.id, UpdateBeadInput::new().status(target_status)))
                };
            futures.push((key.id, fut));
        }

        let repo_name = project_cfg.name;
        cx.spawn(async move |this, cx| {
            let mut ok_count = 0usize;
            let mut first_err: Option<String> = None;

            for (id, fut) in futures {
                match fut.await {
                    Ok(()) => ok_count += 1,
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(format!("{id}: {err}"));
                        }
                    }
                }
            }

            let _ = this.update(cx, |app, cx| {
                app.refresh_project(project_id.clone(), cx);
                if let Some(err) = first_err {
                    app.push_toast(
                        ToastLevel::Error,
                        format!("Updated {ok_count} in {repo_name}; failed to set {label} ({err})"),
                        Some(project_id),
                        cx,
                    );
                } else {
                    app.push_toast(
                        ToastLevel::Success,
                        format!("Set {ok_count} issue(s) to {label} in {repo_name}"),
                        None,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    tracing::debug!(total, target_status, "Dispatched bulk status update");
}

fn apply_bulk_priority(app: &mut BeadboardApp, priority: u8, cx: &mut Context<BeadboardApp>) {
    let grouped = group_selected_by_project(app);
    if grouped.is_empty() {
        return;
    }

    for (project_id, keys) in grouped {
        let Some(project_cfg) = app.config.project_by_id(&project_id).cloned() else {
            app.push_toast(
                ToastLevel::Error,
                format!("Project '{project_id}' is not configured"),
                None,
                cx,
            );
            continue;
        };
        app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = app.actors.get(&project_id) else {
            continue;
        };

        let mut futures = Vec::with_capacity(keys.len());
        for key in keys {
            futures.push((
                key.id.clone(),
                actor.update(&key.id, UpdateBeadInput::new().priority(priority)),
            ));
        }

        let repo_name = project_cfg.name;
        cx.spawn(async move |this, cx| {
            let mut ok_count = 0usize;
            let mut first_err: Option<String> = None;

            for (id, fut) in futures {
                match fut.await {
                    Ok(()) => ok_count += 1,
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(format!("{id}: {err}"));
                        }
                    }
                }
            }

            let _ = this.update(cx, |app, cx| {
                app.refresh_project(project_id.clone(), cx);
                if let Some(err) = first_err {
                    app.push_toast(
                        ToastLevel::Error,
                        format!(
                            "Updated {ok_count} in {repo_name}; failed to set P{priority} ({err})"
                        ),
                        Some(project_id),
                        cx,
                    );
                } else {
                    app.push_toast(
                        ToastLevel::Success,
                        format!("Set {ok_count} issue(s) to P{priority} in {repo_name}"),
                        None,
                        cx,
                    );
                }
            });
        })
        .detach();
    }
}

fn group_selected_by_project(app: &BeadboardApp) -> BTreeMap<String, Vec<BeadKey>> {
    let mut keys: Vec<BeadKey> = app.multi_selected.iter().cloned().collect();
    keys.sort();
    let mut grouped: BTreeMap<String, Vec<BeadKey>> = BTreeMap::new();
    for key in keys {
        grouped.entry(key.project_id.clone()).or_default().push(key);
    }
    grouped
}

fn ordered_selected_keys(rows: &[FlatTreeRow], selected: &HashSet<BeadKey>) -> Vec<BeadKey> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::with_capacity(selected.len());
    for row in rows {
        if selected.contains(&row.key) && seen.insert(row.key.clone()) {
            ordered.push(row.key.clone());
        }
    }
    let mut remaining: Vec<BeadKey> = selected
        .iter()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    remaining.sort();
    ordered.extend(remaining);
    ordered
}

fn project_dot_color(app: &BeadboardApp, project_id: &str, palette: &BeadPalette) -> Option<Hsla> {
    let color = app
        .store
        .project(project_id)
        .map(|s| s.config.color)
        .or_else(|| app.config.project_by_id(project_id).map(|p| p.color))?;
    Some(palette.project_color(color).0)
}

fn scoped_issue_count(app: &BeadboardApp) -> usize {
    match &app.project_scope {
        ProjectScope::AllProjects => app.store.aggregate_counts().total,
        ProjectScope::SingleProject(id) => app.store.project_counts(id).total,
    }
}

fn render_no_projects_state(palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .bg(palette.bg_canvas)
        .child(
            div()
                .text_size(px(22.))
                .text_color(palette.accent_primary)
                .child("◈"),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child("No repositories connected"),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child("Click \"+ Add / Scan\" in the sidebar to connect your Beads repos."),
        )
}

fn render_no_issues_state(palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1p5()
        .px_6()
        .bg(palette.bg_canvas)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child("No issues yet"),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child("Issues from your connected Beads repositories will appear here."),
        )
}

fn render_no_matches_state(
    palette: &BeadPalette,
    filter_active: bool,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2p5()
        .px_6()
        .bg(palette.bg_canvas)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child("No issues match your current filters"),
        )
        .when(filter_active, |this| {
            this.child(
                Button::new("tree-clear-all-filters")
                    .primary()
                    .xsmall()
                    .label("Clear All Filters")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.filter.reset();
                        this.clear_search(window, cx);
                    })),
            )
        })
}

/// Result of pressing `←` (`CollapseOrParent`) on the current Tree row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeCollapseAction {
    Collapse(BeadKey),
    SelectParent(BeadKey),
    None,
}

/// Result of pressing `→` (`ExpandNode`) on the current Tree row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeExpandAction {
    Expand(BeadKey),
    SelectFirstChild(BeadKey),
    None,
}

/// Compute the next selected key for `j` / `↓` in the flattened tree view.
pub(crate) fn tree_move_next(rows: &[FlatTreeRow], current: Option<&BeadKey>) -> Option<BeadKey> {
    if rows.is_empty() {
        return None;
    }
    let Some(curr) = current else {
        return Some(rows[0].key.clone());
    };
    let Some(idx) = rows.iter().position(|r| &r.key == curr) else {
        return Some(rows[0].key.clone());
    };
    let next_idx = (idx + 1).min(rows.len() - 1);
    Some(rows[next_idx].key.clone())
}

/// Compute the previous selected key for `k` / `↑` in the flattened tree view.
pub(crate) fn tree_move_prev(rows: &[FlatTreeRow], current: Option<&BeadKey>) -> Option<BeadKey> {
    if rows.is_empty() {
        return None;
    }
    let Some(curr) = current else {
        return Some(rows[0].key.clone());
    };
    let Some(idx) = rows.iter().position(|r| &r.key == curr) else {
        return Some(rows[0].key.clone());
    };
    let prev_idx = idx.saturating_sub(1);
    Some(rows[prev_idx].key.clone())
}

/// Compute the action for `←` (`CollapseOrParent`) on the current Tree row.
pub(crate) fn tree_collapse_or_parent<F>(
    rows: &[FlatTreeRow],
    current: Option<&BeadKey>,
    parent_of: F,
) -> TreeCollapseAction
where
    F: Fn(&BeadKey) -> Option<BeadKey>,
{
    let Some(curr) = current else {
        return TreeCollapseAction::None;
    };
    if let Some(row) = rows.iter().find(|r| &r.key == curr)
        && row.has_children
        && row.is_expanded
    {
        return TreeCollapseAction::Collapse(row.key.clone());
    }
    if let Some(parent) = parent_of(curr) {
        return TreeCollapseAction::SelectParent(parent);
    }
    TreeCollapseAction::None
}

/// Compute the action for `→` (`ExpandNode`) on the current Tree row.
pub(crate) fn tree_expand_or_child(
    rows: &[FlatTreeRow],
    current: Option<&BeadKey>,
) -> TreeExpandAction {
    let Some(curr) = current else {
        return TreeExpandAction::None;
    };
    let Some(idx) = rows.iter().position(|r| &r.key == curr) else {
        return TreeExpandAction::None;
    };
    let row = &rows[idx];
    if !row.has_children {
        return TreeExpandAction::None;
    }
    if !row.is_expanded {
        return TreeExpandAction::Expand(row.key.clone());
    }
    if let Some(next_row) = rows.get(idx + 1)
        && next_row.depth > row.depth
    {
        return TreeExpandAction::SelectFirstChild(next_row.key.clone());
    }
    TreeExpandAction::None
}

/// Compute the inclusive range of visible tree keys between `anchor` and `target`.
///
/// Supports forward and reverse ranges. If `anchor` is missing or not present in `rows`,
/// falls back to `[target]`. If `target` itself is absent from `rows`, returns an empty vec.
pub(crate) fn compute_shift_range(
    rows: &[FlatTreeRow],
    anchor: Option<&BeadKey>,
    target: &BeadKey,
) -> Vec<BeadKey> {
    let Some(target_idx) = rows.iter().position(|r| &r.key == target) else {
        return Vec::new();
    };
    let Some(anchor_idx) = anchor.and_then(|a| rows.iter().position(|r| &r.key == a)) else {
        return vec![target.clone()];
    };
    let (start, end) = if anchor_idx <= target_idx {
        (anchor_idx, target_idx)
    } else {
        (target_idx, anchor_idx)
    };
    rows[start..=end].iter().map(|r| r.key.clone()).collect()
}

/// Format selected issues as a compact Markdown checklist suitable for clipboard export.
pub(crate) fn format_selected_as_markdown(items: &[(BeadKey, &Bead, bool)]) -> String {
    let mut lines = Vec::with_capacity(items.len());
    for (key, bead, is_closed) in items {
        let check = if *is_closed { "x" } else { " " };
        let priority = format!("P{}", bead.priority.min(4));
        let status = if bead.status.trim().is_empty() {
            "open"
        } else {
            bead.status.trim()
        };
        let title = bead.title.trim();
        lines.push(format!(
            "- [{check}] **{}** (`{priority}`, {status}) — {title}",
            key.id
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(project: &str, id: &str) -> FlatTreeRow {
        FlatTreeRow {
            key: BeadKey::new(project, id),
            depth: 0,
            has_children: false,
            is_expanded: false,
            is_last_sibling: false,
            ancestor_continuations: Vec::new(),
        }
    }

    fn bead(id: &str, title: &str, status: &str, priority: u8) -> Bead {
        Bead {
            id: id.to_owned(),
            title: title.to_owned(),
            status: status.to_owned(),
            priority,
            ..Default::default()
        }
    }

    #[test]
    fn tree_keyboard_navigation_helpers_handle_bounds_collapse_expand_and_parent() {
        let epic = FlatTreeRow {
            key: BeadKey::new("bb", "EPIC-1"),
            depth: 0,
            has_children: true,
            is_expanded: true,
            is_last_sibling: false,
            ancestor_continuations: Vec::new(),
        };
        let child = FlatTreeRow {
            key: BeadKey::new("bb", "TASK-1"),
            depth: 1,
            has_children: false,
            is_expanded: false,
            is_last_sibling: true,
            ancestor_continuations: vec![true],
        };
        let collapsed_epic = FlatTreeRow {
            key: BeadKey::new("bb", "EPIC-2"),
            depth: 0,
            has_children: true,
            is_expanded: false,
            is_last_sibling: true,
            ancestor_continuations: Vec::new(),
        };

        let rows = vec![epic.clone(), child.clone(), collapsed_epic.clone()];
        let parent_of = |k: &BeadKey| {
            if k.id == "TASK-1" {
                Some(BeadKey::new("bb", "EPIC-1"))
            } else {
                None
            }
        };

        // Empty list
        assert_eq!(tree_move_next(&[], None), None);
        assert_eq!(tree_move_prev(&[], None), None);

        // No current selection -> selects first row
        assert_eq!(tree_move_next(&rows, None), Some(epic.key.clone()));
        assert_eq!(tree_move_prev(&rows, None), Some(epic.key.clone()));

        // Move next clamps at end
        assert_eq!(
            tree_move_next(&rows, Some(&epic.key)),
            Some(child.key.clone())
        );
        assert_eq!(
            tree_move_next(&rows, Some(&child.key)),
            Some(collapsed_epic.key.clone())
        );
        assert_eq!(
            tree_move_next(&rows, Some(&collapsed_epic.key)),
            Some(collapsed_epic.key.clone())
        );

        // Move prev clamps at start
        assert_eq!(
            tree_move_prev(&rows, Some(&collapsed_epic.key)),
            Some(child.key.clone())
        );
        assert_eq!(
            tree_move_prev(&rows, Some(&epic.key)),
            Some(epic.key.clone())
        );

        // Collapse / Parent
        assert_eq!(
            tree_collapse_or_parent(&rows, Some(&epic.key), parent_of),
            TreeCollapseAction::Collapse(epic.key.clone())
        );
        assert_eq!(
            tree_collapse_or_parent(&rows, Some(&child.key), parent_of),
            TreeCollapseAction::SelectParent(epic.key.clone())
        );
        assert_eq!(
            tree_collapse_or_parent(&rows, Some(&collapsed_epic.key), parent_of),
            TreeCollapseAction::None
        );

        // Expand / First child
        assert_eq!(
            tree_expand_or_child(&rows, Some(&collapsed_epic.key)),
            TreeExpandAction::Expand(collapsed_epic.key.clone())
        );
        assert_eq!(
            tree_expand_or_child(&rows, Some(&epic.key)),
            TreeExpandAction::SelectFirstChild(child.key.clone())
        );
        assert_eq!(
            tree_expand_or_child(&rows, Some(&child.key)),
            TreeExpandAction::None
        );
    }

    #[test]
    fn compute_shift_range_forward_reverse_and_missing_anchor() {
        let rows = vec![
            row("slam", "SLAM-1"),
            row("slam", "SLAM-2"),
            row("bb", "BB-3"),
            row("bb", "BB-4"),
        ];

        // Forward range
        let forward = compute_shift_range(
            &rows,
            Some(&BeadKey::new("slam", "SLAM-2")),
            &BeadKey::new("bb", "BB-4"),
        );
        assert_eq!(
            forward,
            vec![
                BeadKey::new("slam", "SLAM-2"),
                BeadKey::new("bb", "BB-3"),
                BeadKey::new("bb", "BB-4"),
            ]
        );

        // Reverse range
        let reverse = compute_shift_range(
            &rows,
            Some(&BeadKey::new("bb", "BB-3")),
            &BeadKey::new("slam", "SLAM-1"),
        );
        assert_eq!(
            reverse,
            vec![
                BeadKey::new("slam", "SLAM-1"),
                BeadKey::new("slam", "SLAM-2"),
                BeadKey::new("bb", "BB-3"),
            ]
        );

        // Missing anchor (None)
        let no_anchor = compute_shift_range(&rows, None, &BeadKey::new("bb", "BB-3"));
        assert_eq!(no_anchor, vec![BeadKey::new("bb", "BB-3")]);

        // Anchor not in current filtered rows
        let stale_anchor = compute_shift_range(
            &rows,
            Some(&BeadKey::new("slam", "SLAM-999")),
            &BeadKey::new("slam", "SLAM-2"),
        );
        assert_eq!(stale_anchor, vec![BeadKey::new("slam", "SLAM-2")]);

        // Target absent from rows
        let missing_target = compute_shift_range(
            &rows,
            Some(&BeadKey::new("slam", "SLAM-1")),
            &BeadKey::new("bb", "BB-999"),
        );
        assert!(missing_target.is_empty());
    }

    #[test]
    fn format_selected_as_markdown_formats_open_and_closed_items() {
        assert_eq!(format_selected_as_markdown(&[]), "");

        let b1 = bead("SLAM-10", "Fix parser edge case", "in_progress", 0);
        let b2 = bead("BB-4", "Ship tree view  ", "closed", 2);
        let b3 = bead("BB-5", "Untriaged item", "", 9);
        let items = vec![
            (BeadKey::new("slam", "SLAM-10"), &b1, false),
            (BeadKey::new("bb", "BB-4"), &b2, true),
            (BeadKey::new("bb", "BB-5"), &b3, false),
        ];

        assert_eq!(
            format_selected_as_markdown(&items),
            concat!(
                "- [ ] **SLAM-10** (`P0`, in_progress) — Fix parser edge case\n",
                "- [x] **BB-4** (`P2`, closed) — Ship tree view\n",
                "- [ ] **BB-5** (`P4`, open) — Untriaged item"
            )
        );
    }
}
