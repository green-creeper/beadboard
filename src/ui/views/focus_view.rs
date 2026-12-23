//! Focus & Needs You triage view (View 3).
//!
//! Surfaces agent-flagged `bd human` decisions at the top with downstream blast
//! radius indicators and quick dismiss actions, followed by a 3-column Focus
//! layout (`In Flight`, `Blocked`, `Next Up` P0/P1 ready work) with optional
//! assignee swimlanes and a collapsible Recently Finished section.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px, rgb,
};

use crate::beads::types::{Bead, BeadKey};
use crate::store::{
    ProjectScope, QueryFilter, SortOrder, StatusFilter, UnifiedStore, format_relative_age,
};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ToastLevel;
use crate::ui::theme::BeadPalette;

const RECENT_COMPLETIONS_LIMIT: usize = 7;
const UNBLOCK_HIGHLIGHT_MS: i64 = 2_000;

/// Persistent UI state for the Focus & Needs You view.
#[derive(Default)]
pub struct FocusViewState {
    pub group_by_assignee: bool,
    pub show_recently_finished: bool,
    pub show_all_finished: bool,
    pub needs_you_collapsed: bool,
    pub optimistically_resolved: HashSet<BeadKey>,
}

/// Non-closed issues partitioned into the three Focus View columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusBuckets {
    pub in_flight: Vec<BeadKey>,
    pub blocked: Vec<BeadKey>,
    pub next_up: Vec<BeadKey>,
}

impl FocusBuckets {
    /// Total number of issues across all three Focus columns.
    pub fn total(&self) -> usize {
        self.in_flight.len() + self.blocked.len() + self.next_up.len()
    }
}

/// One horizontal swimlane when grouping Focus View by assignee.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssigneeLane {
    pub label: String,
    pub is_unassigned: bool,
    pub buckets: FocusBuckets,
}

/// Partition scoped bead keys into **In Flight**, **Blocked**, and **Next Up** (P0/P1 ready).
///
/// - **In Flight**: non-closed beads with status `in_progress` (or `in-progress`) or `hooked`.
/// - **Blocked**: non-closed beads with `computed.is_blocked == true`.
/// - **Next Up**: non-closed beads with `computed.is_ready == true` and `priority <= 1`.
///
/// P2–P4 ready beads and closed beads are intentionally excluded from these buckets.
pub fn partition_focus_buckets(store: &UnifiedStore, keys: &[BeadKey]) -> FocusBuckets {
    let mut buckets = FocusBuckets::default();

    for key in keys {
        let Some(bead) = store.get_bead(key) else {
            continue;
        };
        let Some(computed) = store.get_computed(key) else {
            continue;
        };
        if computed.is_closed {
            continue;
        }

        let status = bead.status.trim().to_ascii_lowercase();
        if matches!(status.as_str(), "in_progress" | "in-progress" | "hooked") {
            buckets.in_flight.push(key.clone());
        } else if computed.is_blocked {
            buckets.blocked.push(key.clone());
        } else if computed.is_ready && bead.priority <= 1 {
            buckets.next_up.push(key.clone());
        }
    }

    sort_bucket_keys(store, &mut buckets.in_flight);
    sort_bucket_keys(store, &mut buckets.blocked);
    sort_bucket_keys(store, &mut buckets.next_up);
    buckets
}

/// Group Focus buckets into horizontal assignee swimlanes sorted alphabetically,
/// with a `"No assignee"` lane appended last when any unassigned items exist.
pub fn group_by_assignee_lanes(store: &UnifiedStore, buckets: &FocusBuckets) -> Vec<AssigneeLane> {
    let mut named: BTreeMap<(String, String), FocusBuckets> = BTreeMap::new();
    let mut unassigned = FocusBuckets::default();

    let mut insert = |key: &BeadKey, slot: fn(&mut FocusBuckets) -> &mut Vec<BeadKey>| {
        let raw_assignee = store
            .get_bead(key)
            .and_then(|b| b.assignee.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match raw_assignee {
            Some(name) => {
                let map_key = (name.to_ascii_lowercase(), name.to_owned());
                slot(named.entry(map_key).or_default()).push(key.clone());
            }
            None => {
                slot(&mut unassigned).push(key.clone());
            }
        }
    };

    for key in &buckets.in_flight {
        insert(key, |b| &mut b.in_flight);
    }
    for key in &buckets.blocked {
        insert(key, |b| &mut b.blocked);
    }
    for key in &buckets.next_up {
        insert(key, |b| &mut b.next_up);
    }

    let mut lanes: Vec<AssigneeLane> = named
        .into_iter()
        .map(|((_, display), mut lane_buckets)| {
            sort_bucket_keys(store, &mut lane_buckets.in_flight);
            sort_bucket_keys(store, &mut lane_buckets.blocked);
            sort_bucket_keys(store, &mut lane_buckets.next_up);
            AssigneeLane {
                label: display,
                is_unassigned: false,
                buckets: lane_buckets,
            }
        })
        .collect();

    if unassigned.total() > 0 {
        sort_bucket_keys(store, &mut unassigned.in_flight);
        sort_bucket_keys(store, &mut unassigned.blocked);
        sort_bucket_keys(store, &mut unassigned.next_up);
        lanes.push(AssigneeLane {
            label: "No assignee".to_owned(),
            is_unassigned: true,
            buckets: unassigned,
        });
    }

    lanes
}

/// Select recently finished (closed) beads sorted newest-first by `closed_at` / `updated_at`.
///
/// Returns `(visible_keys, total_closed_count)`, capping at 7 items unless `show_all` is `true`.
pub fn recent_completions(
    store: &UnifiedStore,
    keys: &[BeadKey],
    show_all: bool,
) -> (Vec<BeadKey>, usize) {
    let mut closed: Vec<BeadKey> = keys
        .iter()
        .filter(|key| store.get_computed(key).is_some_and(|c| c.is_closed))
        .cloned()
        .collect();

    closed.sort_by(|a, b| {
        let ta = completion_timestamp(store, a);
        let tb = completion_timestamp(store, b);
        cmp_opt_dt_desc(ta, tb).then_with(|| a.cmp(b))
    });

    let total = closed.len();
    if !show_all && closed.len() > RECENT_COMPLETIONS_LIMIT {
        closed.truncate(RECENT_COMPLETIONS_LIMIT);
    }
    (closed, total)
}

/// Render the Focus & Needs You triage view (View 3).
pub fn render_focus_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let now = Utc::now();
    let show_project_dot = matches!(app.project_scope, ProjectScope::AllProjects);

    // Needs You queue: scoped by project and excluding optimistically resolved cards.
    let needs_you_items: Vec<BeadKey> = app
        .store
        .all_needs_you()
        .into_iter()
        .filter(|key| in_project_scope(&app.project_scope, key))
        .filter(|key| !app.focus_state.optimistically_resolved.contains(key))
        .collect();

    // Active Focus buckets respect active scope + filter.
    let scoped_keys = app
        .store
        .index()
        .query_keys(&app.filter, SortOrder::Priority, &app.config);
    let buckets = partition_focus_buckets(&app.store, &scoped_keys);

    // Recently Finished ignores `hide_closed` and `status` filter so closed items are always
    // available when the user toggles Recently Finished on.
    let (finished_items, finished_total) = if app.focus_state.show_recently_finished {
        let closed_filter = QueryFilter {
            hide_closed: false,
            status: StatusFilter::All,
            ..app.filter.clone()
        };
        let closed_candidates =
            app.store
                .index()
                .query_keys(&closed_filter, SortOrder::Updated, &app.config);
        recent_completions(
            &app.store,
            &closed_candidates,
            app.focus_state.show_all_finished,
        )
    } else {
        (Vec::new(), 0)
    };

    let group_by_assignee = app.focus_state.group_by_assignee;
    let lanes = if group_by_assignee {
        group_by_assignee_lanes(&app.store, &buckets)
    } else {
        Vec::new()
    };

    let mut content = div()
        .id("focus-view-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_4()
        .p_4();

    // 1. Needs You Triage Queue
    content = content.child(render_needs_you_section(
        app,
        &needs_you_items,
        show_project_dot,
        now,
        &mono_font,
        palette,
        cx,
    ));

    // 2. Focus Header Bar
    content = content.child(render_focus_header_bar(app, &buckets, palette, cx));

    // 3. 3-Column Layout or Assignee Swimlanes
    if group_by_assignee {
        content = content.child(render_assignee_swimlanes(
            app,
            &lanes,
            show_project_dot,
            now,
            &mono_font,
            palette,
            cx,
        ));
    } else {
        content = content.child(render_three_columns(
            app,
            &buckets,
            show_project_dot,
            now,
            &mono_font,
            palette,
            cx,
        ));
    }

    // 4. Recently Finished Section (opt-in toggle)
    if app.focus_state.show_recently_finished {
        content = content.child(render_recently_finished_section(
            app,
            &finished_items,
            finished_total,
            show_project_dot,
            now,
            &mono_font,
            palette,
            cx,
        ));
    }

    div()
        .id("focus-view-root")
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .bg(palette.bg_canvas)
        .child(content)
}

fn render_needs_you_section(
    app: &BeadboardApp,
    items: &[BeadKey],
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    if items.is_empty() {
        let done_style = palette.status_style("closed", None, false, false);
        return div()
            .id("needs-you-all-clear")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(done_style.pill_bg)
            .border_1()
            .border_color(done_style.pill_border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(done_style.pill_text)
            .child(div().text_color(done_style.glyph_color).child("✓"))
            .child("All clear — no agents waiting on you")
            .into_any_element();
    }

    let needs_style = palette.status_style("needs_you", None, false, true);
    let collapsed = app.focus_state.needs_you_collapsed;
    let count = items.len();
    let chevron = if collapsed { "▸" } else { "▾" };

    let mut section = div()
        .id("needs-you-section")
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .id("needs-you-header")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_1p5()
                .rounded(px(7.))
                .bg(needs_style.pill_bg)
                .border_1()
                .border_color(needs_style.pill_border)
                .cursor_pointer()
                .hover(|s| s.border_color(needs_style.glyph_color.alpha(0.65)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.focus_state.needs_you_collapsed = !this.focus_state.needs_you_collapsed;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(needs_style.pill_text)
                                .child(chevron),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(needs_style.glyph_color)
                                .child("●"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(needs_style.pill_text)
                                .child("Needs You"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded_full()
                                .bg(needs_style.glyph_color)
                                .font_family(mono_font.clone())
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Hsla::from(rgb(0xFFFFFF)))
                                .child(count.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(needs_style.pill_text.alpha(0.85))
                        .child("Click a card to respond in the inspector"),
                ),
        );

    if !collapsed {
        let mut cards = div().flex().flex_col().gap_2();
        for (idx, key) in items.iter().enumerate() {
            if let Some(card) =
                render_needs_you_card(app, idx, key, show_project_dot, now, mono_font, palette, cx)
            {
                cards = cards.child(card);
            }
        }
        section = section.child(cards);
    }

    section.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_needs_you_card(
    app: &BeadboardApp,
    idx: usize,
    key: &BeadKey,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> Option<impl IntoElement + use<>> {
    let bead = app.store.get_bead(key)?;
    let computed = app.store.get_computed(key);
    let downstream = computed.map_or(0, |c| c.downstream_waiting_count);
    let needs_style = palette.status_style("needs_you", None, false, true);
    let blocked_style = palette.status_style("blocked", None, true, false);
    let priority_style = palette.priority_style(bead.priority, false);
    let is_selected = app.selected_bead.as_ref() == Some(key);
    let wait_age = format_relative_age(&bead.updated_at, now);
    let project_dot = show_project_dot
        .then(|| project_dot_color(app, &key.project_id, palette))
        .flatten();

    let click_key = key.clone();
    let dismiss_key = key.clone();
    let bead_id = key.id.clone();
    let bead_title = bead.title.clone();
    let card_bg = if is_selected {
        palette.bg_selected
    } else {
        palette.bg_surface
    };
    let card_border = if is_selected {
        needs_style.glyph_color
    } else {
        needs_style.pill_border
    };

    Some(
        div()
            .id(("needs-you-card", idx))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2p5()
            .rounded(px(7.))
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .relative()
            .overflow_hidden()
            .cursor_pointer()
            .hover(|s| s.bg(palette.bg_surface_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.inspector_visible = true;
                this.select_bead(Some(click_key.clone()), cx);
            }))
            // Solid rose left accent stripe
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(3.))
                    .bg(needs_style.glyph_color),
            )
            // Left content column
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .pl_1()
                    // Meta row: project dot + ID + Agent badge + priority + wait time
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .when_some(project_dot, |this, dot| {
                                this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_muted)
                                    .child(bead_id),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(palette.bg_sidebar)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(10.))
                                    .text_color(palette.text_secondary)
                                    .child("🤖 Agent"),
                            )
                            .child(priority_badge(priority_style, mono_font))
                            .when(!wait_age.is_empty(), |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(palette.text_muted)
                                        .child(format!("waiting {wait_age}")),
                                )
                            }),
                    )
                    // Title + downstream blast radius pill
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(bead_title),
                            )
                            .when(downstream > 0, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(blocked_style.pill_bg)
                                        .border_1()
                                        .border_color(blocked_style.pill_border)
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(blocked_style.pill_text)
                                        .child(blast_radius_label(downstream)),
                                )
                            }),
                    ),
            )
            // Right inline Dismiss button
            .child(
                div()
                    .flex_none()
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        Button::new(("needs-you-dismiss", idx))
                            .ghost()
                            .xsmall()
                            .label("Dismiss")
                            .tooltip("Dismiss human flag and close")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                dispatch_focus_dismiss(this, dismiss_key.clone(), cx);
                            })),
                    ),
            ),
    )
}

fn render_focus_header_bar(
    app: &BeadboardApp,
    buckets: &FocusBuckets,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let grouped = app.focus_state.group_by_assignee;
    let show_finished = app.focus_state.show_recently_finished;

    div()
        .id("focus-header-bar")
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .pb_2()
        .border_b_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child("Focus"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "{} in flight · {} blocked · {} next up",
                            buckets.in_flight.len(),
                            buckets.blocked.len(),
                            buckets.next_up.len()
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(toggle_chip(
                    "focus-toggle-group-assignee",
                    if grouped {
                        "Group: Assignee"
                    } else {
                        "Group by Assignee"
                    },
                    grouped,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.focus_state.group_by_assignee = !this.focus_state.group_by_assignee;
                        cx.notify();
                    }),
                ))
                .child(toggle_chip(
                    "focus-toggle-recently-finished",
                    "Recently Finished",
                    show_finished,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.focus_state.show_recently_finished =
                            !this.focus_state.show_recently_finished;
                        cx.notify();
                    }),
                )),
        )
}

fn toggle_chip<F>(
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
        .text_size(px(11.))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            palette.accent_primary
        } else {
            palette.text_secondary
        })
        .cursor_pointer()
        .hover(|s| s.bg(palette.bg_surface_hover))
        .on_click(on_click)
        .child(label)
}

fn render_three_columns(
    app: &BeadboardApp,
    buckets: &FocusBuckets,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_row()
        .items_start()
        .w_full()
        .gap_3()
        .child(render_focus_column(
            app,
            "focus-col-in-flight",
            "In Flight",
            None,
            "in_progress",
            &buckets.in_flight,
            "No work actively in flight",
            show_project_dot,
            now,
            mono_font,
            palette,
            cx,
        ))
        .child(render_focus_column(
            app,
            "focus-col-blocked",
            "Blocked",
            None,
            "blocked",
            &buckets.blocked,
            "Nothing currently blocked",
            show_project_dot,
            now,
            mono_font,
            palette,
            cx,
        ))
        .child(render_focus_column(
            app,
            "focus-col-next-up",
            "Next Up",
            Some("P0/P1 Ready"),
            "open",
            &buckets.next_up,
            "No P0/P1 ready items",
            show_project_dot,
            now,
            mono_font,
            palette,
            cx,
        ))
}

#[allow(clippy::too_many_arguments)]
fn render_focus_column(
    app: &BeadboardApp,
    id: &'static str,
    title: &'static str,
    subtitle: Option<&'static str>,
    status_hint: &'static str,
    keys: &[BeadKey],
    empty_label: &'static str,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let style = palette.status_style(status_hint, None, status_hint == "blocked", false);
    let mut col = div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_2()
        .p_2p5()
        .rounded(px(8.))
        .bg(palette.bg_sidebar)
        .border_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_0p5()
                .pb_1()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(style.glyph_color)
                                .child(style.glyph),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(title),
                        )
                        .when_some(subtitle, |this, sub| {
                            this.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(palette.text_muted)
                                    .child(sub),
                            )
                        }),
                )
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.))
                        .rounded_full()
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .font_family(mono_font.clone())
                        .text_size(px(10.))
                        .text_color(palette.text_secondary)
                        .child(keys.len().to_string()),
                ),
        );

    if keys.is_empty() {
        col = col.child(
            div()
                .px_2()
                .py_4()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(empty_label),
        );
    } else {
        let mut list = div().flex().flex_col().gap_1p5();
        for (idx, key) in keys.iter().enumerate() {
            if let Some(card) = render_focus_card(
                app,
                (id, idx),
                key,
                show_project_dot,
                true,
                now,
                mono_font,
                palette,
                cx,
            ) {
                list = list.child(card);
            }
        }
        col = col.child(list);
    }

    col
}

fn render_assignee_swimlanes(
    app: &BeadboardApp,
    lanes: &[AssigneeLane],
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    if lanes.is_empty() {
        return div()
            .id("focus-swimlanes-empty")
            .px_4()
            .py_6()
            .rounded(px(8.))
            .bg(palette.bg_sidebar)
            .border_1()
            .border_color(palette.border_subtle)
            .text_xs()
            .text_color(palette.text_muted)
            .child("No active Focus items match the current scope and filters.")
            .into_any_element();
    }

    let wip_style = palette.status_style("in_progress", None, false, false);
    let blocked_style = palette.status_style("blocked", None, true, false);
    let ready_style = palette.status_style("open", None, false, false);

    let mut container = div()
        .id("focus-swimlanes")
        .flex()
        .flex_col()
        .w_full()
        .gap_3()
        // Shared column headers above all lanes
        .child(
            div()
                .flex()
                .flex_row()
                .w_full()
                .gap_3()
                .px_3()
                .child(swimlane_column_header(
                    wip_style.glyph,
                    wip_style.glyph_color,
                    "In Flight",
                    None,
                    palette,
                ))
                .child(swimlane_column_header(
                    blocked_style.glyph,
                    blocked_style.glyph_color,
                    "Blocked",
                    None,
                    palette,
                ))
                .child(swimlane_column_header(
                    ready_style.glyph,
                    ready_style.glyph_color,
                    "Next Up",
                    Some("P0/P1 Ready"),
                    palette,
                )),
        );

    for (lane_idx, lane) in lanes.iter().enumerate() {
        let label_color = if lane.is_unassigned {
            palette.text_muted
        } else {
            palette.text_primary
        };

        container = container.child(
            div()
                .id(("focus-lane", lane_idx))
                .flex()
                .flex_col()
                .gap_2()
                .p_2p5()
                .rounded(px(8.))
                .bg(palette.bg_sidebar)
                .border_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px_0p5()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(label_color)
                                        .child(lane.label.clone()),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(palette.bg_surface)
                                        .border_1()
                                        .border_color(palette.border_subtle)
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.))
                                        .text_color(palette.text_secondary)
                                        .child(lane.buckets.total().to_string()),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .w_full()
                        .gap_3()
                        .child(render_swimlane_cell(
                            app,
                            "lane-in-flight",
                            lane_idx,
                            &lane.buckets.in_flight,
                            show_project_dot,
                            now,
                            mono_font,
                            palette,
                            cx,
                        ))
                        .child(render_swimlane_cell(
                            app,
                            "lane-blocked",
                            lane_idx,
                            &lane.buckets.blocked,
                            show_project_dot,
                            now,
                            mono_font,
                            palette,
                            cx,
                        ))
                        .child(render_swimlane_cell(
                            app,
                            "lane-next-up",
                            lane_idx,
                            &lane.buckets.next_up,
                            show_project_dot,
                            now,
                            mono_font,
                            palette,
                            cx,
                        )),
                ),
        );
    }

    container.into_any_element()
}

fn swimlane_column_header(
    glyph: &'static str,
    glyph_color: Hsla,
    title: &'static str,
    subtitle: Option<&'static str>,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .text_size(px(12.))
                .text_color(glyph_color)
                .child(glyph),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .child(title),
        )
        .when_some(subtitle, |this, sub| {
            this.child(
                div()
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .child(sub),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn render_swimlane_cell(
    app: &BeadboardApp,
    prefix: &'static str,
    lane_idx: usize,
    keys: &[BeadKey],
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut cell = div().flex().flex_col().flex_1().min_w_0().gap_1p5();
    if keys.is_empty() {
        cell = cell.child(
            div()
                .px_2()
                .py_2()
                .rounded(px(6.))
                .border_1()
                .border_color(palette.border_subtle.alpha(0.5))
                .text_size(px(11.))
                .text_color(palette.text_disabled)
                .child("—"),
        );
        return cell;
    }

    for (card_idx, key) in keys.iter().enumerate() {
        let salt = lane_idx * 1_000 + card_idx;
        if let Some(card) = render_focus_card(
            app,
            (prefix, salt),
            key,
            show_project_dot,
            false,
            now,
            mono_font,
            palette,
            cx,
        ) {
            cell = cell.child(card);
        }
    }
    cell
}

#[allow(clippy::too_many_arguments)]
fn render_focus_card(
    app: &BeadboardApp,
    id: (&'static str, usize),
    key: &BeadKey,
    show_project_dot: bool,
    show_assignee: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> Option<impl IntoElement + use<>> {
    let bead = app.store.get_bead(key)?;
    let computed = app.store.get_computed(key);
    let category = app
        .store
        .index()
        .status_category(&key.project_id, &bead.status);
    let is_closed = computed.is_some_and(|c| c.is_closed);
    let is_blocked = computed.is_some_and(|c| c.is_blocked);
    let needs_you = computed.is_some_and(|c| c.needs_you);
    let unmet_blockers = computed.map_or(0, |c| c.unmet_blockers.len());
    let downstream = computed.map_or(0, |c| c.downstream_waiting_count);
    let status_style = palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
    let ready_style = palette.status_style("open", None, false, false);
    let priority_style = palette.priority_style(bead.priority, is_closed);
    let is_selected = app.selected_bead.as_ref() == Some(key);
    let is_recently_unblocked = app.store.recently_unblocked().get(key).is_some_and(|ts| {
        now.signed_duration_since(*ts).num_milliseconds() <= UNBLOCK_HIGHLIGHT_MS
    });
    let project_dot = show_project_dot
        .then(|| project_dot_color(app, &key.project_id, palette))
        .flatten();
    let age = format_relative_age(&bead.updated_at, now);
    let assignee = bead
        .assignee
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let card_bg = if is_selected {
        palette.bg_selected
    } else if is_recently_unblocked {
        palette.unblock_flash
    } else {
        palette.bg_surface
    };

    let card_border = if is_selected {
        palette.accent_primary
    } else if is_recently_unblocked {
        ready_style.glyph_color
    } else {
        palette.border_subtle
    };

    let click_key = key.clone();
    let bead_id = key.id.clone();
    let bead_title = bead.title.clone();

    Some(
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2p5()
            .rounded(px(7.))
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .cursor_pointer()
            .hover(|s| {
                if is_selected {
                    s
                } else {
                    s.bg(palette.bg_surface_hover)
                        .border_color(palette.border_strong)
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.inspector_visible = true;
                this.select_bead(Some(click_key.clone()), cx);
            }))
            // Top row: status glyph + optional project dot + ID + priority badge
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(status_style.glyph_color)
                                    .child(status_style.glyph),
                            )
                            .when_some(project_dot, |this, dot| {
                                this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.))
                                    .text_color(palette.text_muted)
                                    .child(bead_id),
                            ),
                    )
                    .child(priority_badge(priority_style, mono_font)),
            )
            // Title
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(bead_title),
            )
            // Footer: blocker/blast chips + assignee + age
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .when(is_recently_unblocked, |this| {
                                this.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(ready_style.pill_bg)
                                        .border_1()
                                        .border_color(ready_style.pill_border)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(ready_style.pill_text)
                                        .child("Unblocked"),
                                )
                            })
                            .when(unmet_blockers > 0, |this| {
                                this.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(palette.warning_accent.alpha(0.35))
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.))
                                        .text_color(palette.warning_accent)
                                        .child(format!("⊘ {unmet_blockers}")),
                                )
                            })
                            .when(downstream > 0, |this| {
                                this.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(palette.bg_sidebar)
                                        .border_1()
                                        .border_color(palette.border_subtle)
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.))
                                        .text_color(palette.text_secondary)
                                        .child(blast_radius_label(downstream)),
                                )
                            })
                            .when(show_assignee, |this| {
                                this.when_some(assignee, |this, name| {
                                    this.child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(palette.text_secondary)
                                            .child(name),
                                    )
                                })
                            }),
                    )
                    .when(!age.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .font_family(mono_font.clone())
                                .text_size(px(10.))
                                .text_color(palette.text_muted)
                                .child(age),
                        )
                    }),
            ),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_recently_finished_section(
    app: &BeadboardApp,
    items: &[BeadKey],
    total: usize,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let done_style = palette.status_style("closed", None, false, false);
    let show_all = app.focus_state.show_all_finished;
    let can_toggle = total > RECENT_COMPLETIONS_LIMIT;

    let mut section = div()
        .id("focus-recently-finished")
        .flex()
        .flex_col()
        .gap_2()
        .p_2p5()
        .rounded(px(8.))
        .bg(palette.bg_sidebar)
        .border_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_0p5()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(done_style.glyph_color.alpha(0.75))
                                .child("✓"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("Recently Finished"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded_full()
                                .bg(palette.bg_surface)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .font_family(mono_font.clone())
                                .text_size(px(10.))
                                .text_color(palette.text_secondary)
                                .child(if items.len() < total {
                                    format!("{} of {total}", items.len())
                                } else {
                                    total.to_string()
                                }),
                        ),
                )
                .when(can_toggle, |this| {
                    let label = if show_all {
                        "Show latest 7".to_owned()
                    } else {
                        format!("Show all {total} completed")
                    };
                    this.child(
                        Button::new("focus-toggle-all-finished")
                            .ghost()
                            .xsmall()
                            .label(label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.focus_state.show_all_finished =
                                    !this.focus_state.show_all_finished;
                                cx.notify();
                            })),
                    )
                }),
        );

    if items.is_empty() {
        section = section.child(
            div()
                .px_2()
                .py_3()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("No completed issues in this scope."),
        );
    } else {
        let mut list = div().flex().flex_col().gap_1();
        for (idx, key) in items.iter().enumerate() {
            if let Some(bead) = app.store.get_bead(key) {
                let is_selected = app.selected_bead.as_ref() == Some(key);
                let priority_style = palette.priority_style(bead.priority, true);
                let project_dot = show_project_dot
                    .then(|| project_dot_color(app, &key.project_id, palette))
                    .flatten();
                let ts = bead.closed_at.as_deref().unwrap_or(&bead.updated_at);
                let age = format_relative_age(ts, now);
                let click_key = key.clone();
                let bead_id = key.id.clone();
                let bead_title = bead.title.clone();

                list = list.child(
                    div()
                        .id(("focus-finished-row", idx))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .h(px(30.))
                        .px_2()
                        .rounded(px(6.))
                        .bg(if is_selected {
                            palette.bg_selected
                        } else {
                            palette.bg_surface
                        })
                        .border_1()
                        .border_color(if is_selected {
                            palette.accent_primary
                        } else {
                            palette.border_subtle
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.bg_surface_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspector_visible = true;
                            this.select_bead(Some(click_key.clone()), cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(done_style.glyph_color.alpha(0.75))
                                        .child("✓"),
                                )
                                .when_some(project_dot, |this, dot| {
                                    this.child(
                                        div().flex_none().size(px(6.)).rounded_full().bg(dot),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(mono_font.clone())
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(bead_id),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text_secondary)
                                        .child(bead_title),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_none()
                                .child(priority_badge(priority_style, mono_font))
                                .when(!age.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(palette.text_muted)
                                            .child(age),
                                    )
                                }),
                        ),
                );
            }
        }
        section = section.child(list);
    }

    section
}

fn dispatch_focus_dismiss(app: &mut BeadboardApp, key: BeadKey, cx: &mut Context<BeadboardApp>) {
    let Some(project_cfg) = app.config.project_by_id(&key.project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {} not configured", key.project_id),
            None,
            cx,
        );
        return;
    };
    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&key.project_id) else {
        return;
    };

    // Optimistically hide the card immediately until live journal / refresh confirms.
    app.focus_state.optimistically_resolved.insert(key.clone());
    cx.notify();

    let fut = actor.human_dismiss(&key.id, true);
    cx.spawn(async move |this, cx| {
        let res = fut.await;
        let _ = this.update(cx, |app, cx| match res {
            Ok(()) => {
                app.refresh_project(key.project_id.clone(), cx);
                app.push_toast(
                    ToastLevel::Success,
                    format!("Dismissed {}", key.id),
                    None,
                    cx,
                );
            }
            Err(err) => {
                app.focus_state.optimistically_resolved.remove(&key);
                app.push_toast(
                    ToastLevel::Error,
                    format!("Failed to dismiss {}: {err}", key.id),
                    None,
                    cx,
                );
                cx.notify();
            }
        });
    })
    .detach();
}

fn priority_badge(
    style: crate::ui::theme::PriorityStyle,
    mono_font: &SharedString,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(16.))
        .min_w(px(22.))
        .px_1()
        .rounded(px(4.))
        .bg(style.bg)
        .border_1()
        .border_color(style.border)
        .font_family(mono_font.clone())
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style.text)
        .child(style.label)
}

fn blast_radius_label(count: usize) -> String {
    if count == 1 {
        "Blocks 1 bead".to_owned()
    } else {
        format!("Blocks {count} beads")
    }
}

fn in_project_scope(scope: &ProjectScope, key: &BeadKey) -> bool {
    match scope {
        ProjectScope::AllProjects => true,
        ProjectScope::SingleProject(id) => &key.project_id == id,
    }
}

fn project_dot_color(app: &BeadboardApp, project_id: &str, palette: &BeadPalette) -> Option<Hsla> {
    app.config
        .project_by_id(project_id)
        .map(|p| palette.project_color(p.color).0)
}

fn sort_bucket_keys(store: &UnifiedStore, keys: &mut [BeadKey]) {
    keys.sort_by(|a, b| {
        let ba = store.get_bead(a);
        let bb = store.get_bead(b);
        let pa = ba.map_or(u8::MAX, |x| x.priority);
        let pb = bb.map_or(u8::MAX, |x| x.priority);
        let ta = store.get_computed(a).and_then(|c| c.effective_updated_at);
        let tb = store.get_computed(b).and_then(|c| c.effective_updated_at);

        pa.cmp(&pb)
            .then_with(|| cmp_opt_dt_desc(ta, tb))
            .then_with(|| a.cmp(b))
    });
}

fn completion_timestamp(store: &UnifiedStore, key: &BeadKey) -> Option<DateTime<Utc>> {
    let bead: &Bead = store.get_bead(key)?;
    bead.closed_at
        .as_deref()
        .and_then(parse_rfc3339)
        .or_else(|| parse_rfc3339(&bead.updated_at))
        .or_else(|| store.get_computed(key).and_then(|c| c.effective_updated_at))
}

fn parse_rfc3339(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn cmp_opt_dt_desc(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::RawDep;
    use crate::config::{ProjectColor, ProjectConfig};
    use std::path::PathBuf;

    fn make_project(id: &str) -> ProjectConfig {
        ProjectConfig {
            id: id.to_owned(),
            name: id.to_owned(),
            path: PathBuf::from(format!("/tmp/{id}")),
            color: ProjectColor::Indigo,
            pinned: false,
            enabled: true,
            prefix: Some(id.to_owned()),
        }
    }

    fn make_bead(
        id: &str,
        status: &str,
        priority: u8,
        assignee: Option<&str>,
        updated_at: &str,
        closed_at: Option<&str>,
    ) -> Bead {
        Bead {
            id: id.to_owned(),
            title: format!("Issue {id}"),
            status: status.to_owned(),
            priority,
            assignee: assignee.map(ToOwned::to_owned),
            updated_at: updated_at.to_owned(),
            closed_at: closed_at.map(ToOwned::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn partition_focus_buckets_filters_in_flight_blocked_and_p0_p1_next_up() {
        let mut blocked_by_dep =
            make_bead("blk-dep", "open", 0, None, "2026-12-20T10:00:00Z", None);
        blocked_by_dep.dependencies.push(RawDep {
            issue_id: None,
            depends_on_id: "wip-1".to_owned(),
            dep_type: "blocks".to_owned(),
            title: None,
            status: None,
            priority: None,
        });

        let beads = vec![
            make_bead(
                "wip-1",
                "in_progress",
                2,
                None,
                "2026-12-20T10:00:00Z",
                None,
            ),
            make_bead("wip-2", "hooked", 1, None, "2026-12-20T11:00:00Z", None),
            make_bead(
                "blk-status",
                "blocked",
                1,
                None,
                "2026-12-20T10:00:00Z",
                None,
            ),
            blocked_by_dep,
            make_bead("next-p0", "open", 0, None, "2026-12-20T09:00:00Z", None),
            make_bead("next-p1", "open", 1, None, "2026-12-20T12:00:00Z", None),
            // P2–P4 ready must be excluded from Next Up.
            make_bead("skip-p2", "open", 2, None, "2026-12-20T12:00:00Z", None),
            make_bead("skip-p3", "open", 3, None, "2026-12-20T12:00:00Z", None),
            make_bead("skip-p4", "open", 4, None, "2026-12-20T12:00:00Z", None),
            // Closed and deferred must be excluded from all three buckets.
            make_bead(
                "done-1",
                "closed",
                0,
                None,
                "2026-12-20T12:00:00Z",
                Some("2026-12-20T12:00:00Z"),
            ),
            make_bead("def-1", "deferred", 0, None, "2026-12-20T12:00:00Z", None),
        ];

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("bb"),
            beads,
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let all_keys: Vec<BeadKey> = store.index().iter().map(|(k, _)| k.clone()).collect();
        let buckets = partition_focus_buckets(&store, &all_keys);

        fn ids(xs: &[BeadKey]) -> Vec<&str> {
            xs.iter().map(|k| k.id.as_str()).collect()
        }
        assert_eq!(ids(&buckets.in_flight), vec!["wip-2", "wip-1"]);
        assert_eq!(ids(&buckets.blocked), vec!["blk-dep", "blk-status"]);
        assert_eq!(ids(&buckets.next_up), vec!["next-p0", "next-p1"]);
    }

    #[test]
    fn group_by_assignee_lanes_sorts_alphabetically_with_no_assignee_last() {
        let beads = vec![
            make_bead(
                "a-1",
                "in_progress",
                1,
                Some("Zoe"),
                "2026-12-20T10:00:00Z",
                None,
            ),
            make_bead(
                "a-2",
                "blocked",
                1,
                Some("alice"),
                "2026-12-20T10:00:00Z",
                None,
            ),
            make_bead("a-3", "open", 0, None, "2026-12-20T10:00:00Z", None),
            make_bead("a-4", "open", 1, Some("Bob"), "2026-12-20T10:00:00Z", None),
            make_bead(
                "a-5",
                "in_progress",
                0,
                Some("  "),
                "2026-12-20T10:00:00Z",
                None,
            ),
        ];

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("bb"),
            beads,
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let all_keys: Vec<BeadKey> = store.index().iter().map(|(k, _)| k.clone()).collect();
        let buckets = partition_focus_buckets(&store, &all_keys);
        let lanes = group_by_assignee_lanes(&store, &buckets);

        let labels: Vec<(&str, bool)> = lanes
            .iter()
            .map(|l| (l.label.as_str(), l.is_unassigned))
            .collect();
        assert_eq!(
            labels,
            vec![
                ("alice", false),
                ("Bob", false),
                ("Zoe", false),
                ("No assignee", true),
            ]
        );
        assert_eq!(lanes[0].buckets.blocked.len(), 1);
        assert_eq!(lanes[1].buckets.next_up.len(), 1);
        assert_eq!(lanes[2].buckets.in_flight.len(), 1);
        assert_eq!(lanes[3].buckets.in_flight.len(), 1);
        assert_eq!(lanes[3].buckets.next_up.len(), 1);
    }

    #[test]
    fn recent_completions_caps_at_seven_and_sorts_newest_first() {
        let mut beads = Vec::new();
        for i in 1..=10 {
            let closed_ts = format!("2026-12-{i:02}T12:00:00Z");
            beads.push(make_bead(
                &format!("done-{i:02}"),
                "closed",
                2,
                None,
                "2026-12-01T00:00:00Z",
                Some(&closed_ts),
            ));
        }
        // Include an open issue to verify it is excluded.
        beads.push(make_bead(
            "open-1",
            "open",
            0,
            None,
            "2026-12-25T12:00:00Z",
            None,
        ));

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            make_project("bb"),
            beads,
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );

        let all_keys: Vec<BeadKey> = store.index().iter().map(|(k, _)| k.clone()).collect();

        let (capped, total) = recent_completions(&store, &all_keys, false);
        assert_eq!(total, 10);
        assert_eq!(capped.len(), 7);
        assert_eq!(capped[0].id, "done-10");
        assert_eq!(capped[6].id, "done-04");

        let (all, total_all) = recent_completions(&store, &all_keys, true);
        assert_eq!(total_all, 10);
        assert_eq!(all.len(), 10);
        assert_eq!(all[0].id, "done-10");
        assert_eq!(all[9].id, "done-01");
    }
}
