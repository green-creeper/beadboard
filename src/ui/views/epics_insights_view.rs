//! Epics Progress View & Insights Metrics Dashboard (View 5).
//!
//! Houses two sub-tabs:
//! - **Epics (`M6.1`)**: Progress cards for every epic in the active scope with
//!   completion bars, blocked-child warnings, expandable child lists, `+ Add Child`,
//!   and `Open in Tree` drill-down.
//! - **Insights (`M6.2`)**: Scope-aware KPI summary cards, semantic status
//!   distribution stacked bar, P0–P4 priority breakdown, 14d/30d created-vs-closed
//!   velocity chart, human-vs-agent split, and stale (> 7 days) issue triage list.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px, relative,
};

use crate::beads::types::{Bead, BeadKey, StatusCategory};
use crate::config::AppConfig;
use crate::store::graph::parse_rfc3339;
use crate::store::{ProjectScope, SortOrder, UnifiedStore, format_relative_age};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::modals::CreateDraft;
use crate::ui::state::ActiveView;
use crate::ui::theme::{BeadPalette, PriorityStyle};

const DEFAULT_VELOCITY_WINDOW_DAYS: usize = 14;
const EXTENDED_VELOCITY_WINDOW_DAYS: usize = 30;
const STALE_THRESHOLD_DAYS: i64 = 7;
const STALE_DISPLAY_LIMIT: usize = 25;
const VELOCITY_CHART_HEIGHT: f32 = 112.0;

/// Active sub-tab inside View 5 (`Epics & Insights`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EpicsInsightsTab {
    #[default]
    Epics,
    Insights,
}

/// Persistent UI state for the Epics & Insights view (View 5).
#[derive(Default)]
pub struct EpicsInsightsState {
    pub active_tab: EpicsInsightsTab,
    pub expanded_epics: HashSet<BeadKey>,
    /// Velocity chart window in days (`0` or `14` = 14 days default, `30` = 30 days).
    pub velocity_window_days: usize,
}

impl EpicsInsightsState {
    /// Normalize the velocity window (`0` and values other than `30` resolve to `14` days).
    pub fn effective_velocity_window(&self) -> usize {
        if self.velocity_window_days == EXTENDED_VELOCITY_WINDOW_DAYS {
            EXTENDED_VELOCITY_WINDOW_DAYS
        } else {
            DEFAULT_VELOCITY_WINDOW_DAYS
        }
    }
}

/// Count of scoped beads belonging to one mutually-exclusive status bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusBucketCount {
    pub key: &'static str,
    pub label: &'static str,
    pub glyph: &'static str,
    pub count: usize,
}

/// Active vs closed bead counts for a single priority tier (`P0`–`P4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PriorityBucketCount {
    pub priority: u8,
    pub active: usize,
    pub closed: usize,
}

impl PriorityBucketCount {
    /// Combined active + closed count for this priority tier.
    pub fn total(&self) -> usize {
        self.active + self.closed
    }
}

/// Daily created and closed issue counts for the velocity chart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VelocityDayBucket {
    pub date: NaiveDate,
    pub label: String,
    pub created: usize,
    pub closed: usize,
}

/// Contribution split across human actors, AI agents, and unassigned/unknown actors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActorSplitCounts {
    pub human: usize,
    pub agent: usize,
    pub unassigned: usize,
}

impl ActorSplitCounts {
    /// Total beads counted in the actor split.
    pub fn total(&self) -> usize {
        self.human + self.agent + self.unassigned
    }
}

/// Summary row for an active issue untouched for more than 7 days.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleIssueItem {
    pub key: BeadKey,
    pub title: String,
    pub status: String,
    pub priority: u8,
    pub updated_at: String,
    pub age_days: i64,
}

/// Pure, scope-aware metrics bundle rendered by the Insights dashboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsightsMetrics {
    pub total_issues: usize,
    pub open_ready: usize,
    pub in_progress: usize,
    pub blocked: usize,
    pub deferred: usize,
    pub needs_you: usize,
    pub closed: usize,
    pub completion_percent: usize,
    pub status_distribution: Vec<StatusBucketCount>,
    pub priority_breakdown: [PriorityBucketCount; 5],
    pub velocity_window_days: usize,
    pub velocity: Vec<VelocityDayBucket>,
    pub velocity_created_total: usize,
    pub velocity_closed_total: usize,
    pub actor_split: ActorSplitCounts,
    pub stale_issues: Vec<StaleIssueItem>,
}

/// Compute rounded epic completion percentage clamped to `0..=100` (`0/0` -> `0`).
pub fn epic_completion_percent(closed: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    if closed >= total {
        return 100;
    }
    ((closed as f64 / total as f64) * 100.0).round() as usize
}

/// Compute all Insights dashboard metrics for the given `scope` and velocity window.
pub fn compute_insights_metrics(
    store: &UnifiedStore,
    scope: &ProjectScope,
    config: &AppConfig,
    velocity_window_days: usize,
    now: DateTime<Utc>,
) -> InsightsMetrics {
    let window_days = if velocity_window_days == EXTENDED_VELOCITY_WINDOW_DAYS {
        EXTENDED_VELOCITY_WINDOW_DAYS
    } else {
        DEFAULT_VELOCITY_WINDOW_DAYS
    };

    let today = now.date_naive();
    let mut velocity = Vec::with_capacity(window_days);
    let mut velocity_index = HashMap::with_capacity(window_days);
    for offset in (0..window_days).rev() {
        let date = today - Duration::days(offset as i64);
        velocity_index.insert(date, velocity.len());
        velocity.push(VelocityDayBucket {
            date,
            label: date.format("%m/%d").to_string(),
            created: 0,
            closed: 0,
        });
    }

    let mut total_issues = 0usize;
    let mut open_ready = 0usize;
    let mut in_progress = 0usize;
    let mut blocked = 0usize;
    let mut deferred = 0usize;
    let mut needs_you = 0usize;
    let mut closed = 0usize;
    let mut velocity_created_total = 0usize;
    let mut velocity_closed_total = 0usize;
    let mut actor_split = ActorSplitCounts::default();
    let mut stale_issues = Vec::new();
    let mut priority_breakdown: [PriorityBucketCount; 5] = [
        PriorityBucketCount {
            priority: 0,
            ..Default::default()
        },
        PriorityBucketCount {
            priority: 1,
            ..Default::default()
        },
        PriorityBucketCount {
            priority: 2,
            ..Default::default()
        },
        PriorityBucketCount {
            priority: 3,
            ..Default::default()
        },
        PriorityBucketCount {
            priority: 4,
            ..Default::default()
        },
    ];

    let stale_cutoff = Duration::days(STALE_THRESHOLD_DAYS);

    for (key, bead) in store.index().iter() {
        if !in_project_scope(scope, key) {
            continue;
        }

        total_issues += 1;

        let computed = store.get_computed(key);
        let category = store.index().status_category(&key.project_id, &bead.status);
        let is_closed = computed.is_some_and(|c| c.is_closed) || category == StatusCategory::Done;
        let is_blocked = computed.is_some_and(|c| c.is_blocked);
        let is_needs_you = computed.is_some_and(|c| c.needs_you);

        // Mutually-exclusive status buckets so the stacked distribution sums to 100%.
        if is_closed {
            closed += 1;
        } else if is_needs_you {
            needs_you += 1;
        } else if is_blocked {
            blocked += 1;
        } else if category == StatusCategory::Wip {
            in_progress += 1;
        } else if category == StatusCategory::Frozen {
            deferred += 1;
        } else {
            open_ready += 1;
        }

        // Priority breakdown (active vs closed split).
        let prio_idx = (bead.priority as usize).min(4);
        if is_closed {
            priority_breakdown[prio_idx].closed += 1;
        } else {
            priority_breakdown[prio_idx].active += 1;
        }

        // Velocity buckets: created_at and (closed_at || updated_at) for closed beads.
        if let Some(created_dt) = bead.created_at.as_deref().and_then(parse_rfc3339)
            && let Some(&bucket_idx) = velocity_index.get(&created_dt.date_naive())
        {
            velocity[bucket_idx].created += 1;
            velocity_created_total += 1;
        }
        if is_closed {
            let closed_dt = bead
                .closed_at
                .as_deref()
                .and_then(parse_rfc3339)
                .or_else(|| parse_rfc3339(&bead.updated_at));
            if let Some(dt) = closed_dt
                && let Some(&bucket_idx) = velocity_index.get(&dt.date_naive())
            {
                velocity[bucket_idx].closed += 1;
                velocity_closed_total += 1;
            }
        }

        // Human vs agent split using `AppConfig::is_human_actor`.
        let actor = bead
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                bead.assignee
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        match actor {
            Some(name) if config.is_human_actor(name) => actor_split.human += 1,
            Some(_) => actor_split.agent += 1,
            None => actor_split.unassigned += 1,
        }

        // Stale issue detection: active (non-closed, non-frozen) beads untouched > 7 days.
        if !is_closed && category != StatusCategory::Frozen {
            let updated_dt = computed
                .and_then(|c| c.effective_updated_at)
                .or_else(|| parse_rfc3339(&bead.updated_at))
                .or_else(|| bead.created_at.as_deref().and_then(parse_rfc3339));
            if let Some(ts) = updated_dt {
                let elapsed = now.signed_duration_since(ts);
                if elapsed > stale_cutoff {
                    let age_ts = if bead.updated_at.trim().is_empty() {
                        bead.created_at.clone().unwrap_or_default()
                    } else {
                        bead.updated_at.clone()
                    };
                    stale_issues.push(StaleIssueItem {
                        key: key.clone(),
                        title: bead.title.clone(),
                        status: bead.status.clone(),
                        priority: bead.priority,
                        updated_at: age_ts,
                        age_days: elapsed.num_days(),
                    });
                }
            }
        }
    }

    stale_issues.sort_by(|a, b| {
        b.age_days
            .cmp(&a.age_days)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.key.cmp(&b.key))
    });

    let status_distribution = vec![
        StatusBucketCount {
            key: "needs_you",
            label: "Needs You",
            glyph: "●",
            count: needs_you,
        },
        StatusBucketCount {
            key: "open",
            label: "Ready",
            glyph: "○",
            count: open_ready,
        },
        StatusBucketCount {
            key: "in_progress",
            label: "In Progress",
            glyph: "◐",
            count: in_progress,
        },
        StatusBucketCount {
            key: "blocked",
            label: "Blocked",
            glyph: "⊘",
            count: blocked,
        },
        StatusBucketCount {
            key: "deferred",
            label: "Deferred",
            glyph: "◌",
            count: deferred,
        },
        StatusBucketCount {
            key: "closed",
            label: "Closed",
            glyph: "✓",
            count: closed,
        },
    ];

    let completion_percent = epic_completion_percent(closed, total_issues);

    InsightsMetrics {
        total_issues,
        open_ready,
        in_progress,
        blocked,
        deferred,
        needs_you,
        closed,
        completion_percent,
        status_distribution,
        priority_breakdown,
        velocity_window_days: window_days,
        velocity,
        velocity_created_total,
        velocity_closed_total,
        actor_split,
        stale_issues,
    }
}

/// Render the Epics Progress & Insights Metrics Dashboard (View 5).
pub fn render_epics_insights_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let now = Utc::now();
    let show_project_dot = matches!(app.project_scope, ProjectScope::AllProjects);
    let active_tab = app.epics_state.active_tab;
    let velocity_window = app.epics_state.effective_velocity_window();

    let epic_keys = collect_scoped_epics(app);
    let (total_children_closed, total_children) =
        epic_keys.iter().fold((0usize, 0usize), |acc, key| {
            let (closed, total) = epic_progress_counts(&app.store, key);
            (acc.0 + closed, acc.1 + total)
        });

    let body = match active_tab {
        EpicsInsightsTab::Epics => render_epics_tab(
            app,
            &epic_keys,
            show_project_dot,
            now,
            &mono_font,
            palette,
            cx,
        )
        .into_any_element(),
        EpicsInsightsTab::Insights => {
            let metrics = compute_insights_metrics(
                &app.store,
                &app.project_scope,
                &app.config,
                velocity_window,
                now,
            );
            render_insights_tab(
                app,
                &metrics,
                show_project_dot,
                now,
                &mono_font,
                palette,
                cx,
            )
            .into_any_element()
        }
    };

    div()
        .id("epics-insights-view-root")
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .bg(palette.bg_canvas)
        .child(render_subtab_switcher_bar(
            active_tab,
            epic_keys.len(),
            total_children_closed,
            total_children,
            velocity_window,
            &mono_font,
            palette,
            cx,
        ))
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn render_subtab_switcher_bar(
    active_tab: EpicsInsightsTab,
    epic_count: usize,
    total_children_closed: usize,
    total_children: usize,
    velocity_window: usize,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let epics_active = active_tab == EpicsInsightsTab::Epics;
    let insights_active = active_tab == EpicsInsightsTab::Insights;

    let epics_tab = div()
        .id("epics-insights-tab-epics")
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .bg(if epics_active {
            palette.bg_surface
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if epics_active {
            palette.border_strong
        } else {
            Hsla::transparent_black()
        })
        .hover(|s| {
            if epics_active {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(cx.listener(|this, _, _, cx| {
            if this.epics_state.active_tab != EpicsInsightsTab::Epics {
                this.epics_state.active_tab = EpicsInsightsTab::Epics;
                cx.notify();
            }
        }))
        .child(
            Icon::new(AssetIconName::Layers)
                .size(px(14.))
                .text_color(if epics_active {
                    palette.accent_primary
                } else {
                    palette.text_muted
                }),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(if epics_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if epics_active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .child("Epics"),
        )
        .child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded_full()
                .bg(if epics_active {
                    palette.bg_selected
                } else {
                    palette.bg_surface_hover
                })
                .font_family(mono_font.clone())
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if epics_active {
                    palette.accent_primary
                } else {
                    palette.text_muted
                })
                .child(epic_count.to_string()),
        );

    let insights_tab = div()
        .id("epics-insights-tab-insights")
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .bg(if insights_active {
            palette.bg_surface
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if insights_active {
            palette.border_strong
        } else {
            Hsla::transparent_black()
        })
        .hover(|s| {
            if insights_active {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(cx.listener(|this, _, _, cx| {
            if this.epics_state.active_tab != EpicsInsightsTab::Insights {
                this.epics_state.active_tab = EpicsInsightsTab::Insights;
                cx.notify();
            }
        }))
        .child(
            Icon::new(AssetIconName::ChartColumn)
                .size(px(14.))
                .text_color(if insights_active {
                    palette.accent_primary
                } else {
                    palette.text_muted
                }),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(if insights_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if insights_active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .child("Insights"),
        );

    let right_controls = match active_tab {
        EpicsInsightsTab::Epics => {
            let epic_word = if epic_count == 1 { "epic" } else { "epics" };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .font_family(mono_font.clone())
                .text_size(px(12.))
                .text_color(palette.text_secondary)
                .child(format!(
                    "{epic_count} {epic_word} · {total_children_closed}/{total_children} children closed"
                ))
                .into_any_element()
        }
        EpicsInsightsTab::Insights => div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child("Velocity:"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p(px(2.))
                    .rounded(px(6.))
                    .bg(palette.bg_surface_hover)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .child(window_toggle_pill(
                        "insights-window-14d",
                        "14d",
                        velocity_window == DEFAULT_VELOCITY_WINDOW_DAYS,
                        DEFAULT_VELOCITY_WINDOW_DAYS,
                        mono_font,
                        palette,
                        cx,
                    ))
                    .child(window_toggle_pill(
                        "insights-window-30d",
                        "30d",
                        velocity_window == EXTENDED_VELOCITY_WINDOW_DAYS,
                        EXTENDED_VELOCITY_WINDOW_DAYS,
                        mono_font,
                        palette,
                        cx,
                    )),
            )
            .into_any_element(),
    };

    div()
        .id("epics-insights-switcher-bar")
        .flex()
        .flex_none()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .px_4()
        .py_2()
        .bg(palette.bg_sidebar)
        .border_b_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .p(px(2.))
                .rounded(px(8.))
                .bg(palette.bg_surface_hover)
                .border_1()
                .border_color(palette.border_subtle)
                .child(epics_tab)
                .child(insights_tab),
        )
        .child(right_controls)
}

fn window_toggle_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    days: usize,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .px_2()
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .bg(if active {
            palette.bg_surface
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if active {
            palette.border_strong
        } else {
            Hsla::transparent_black()
        })
        .font_family(mono_font.clone())
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            palette.text_primary
        } else {
            palette.text_muted
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.epics_state.effective_velocity_window() != days {
                this.epics_state.velocity_window_days = days;
                cx.notify();
            }
        }))
        .child(label)
}

fn render_epics_tab(
    app: &BeadboardApp,
    epic_keys: &[BeadKey],
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut scroll = div()
        .id("epics-list-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_3()
        .p_4();

    if app.config.projects.is_empty() {
        scroll = scroll.child(render_empty_card(
            AssetIconName::Layers,
            "No projects connected",
            "Add or scan a Beads repository to track epic progress.",
            palette,
            None,
        ));
    } else if epic_keys.is_empty() {
        let reset_btn = app.filter.is_active().then(|| {
            Button::new("epics-reset-filters")
                .outline()
                .small()
                .label("Reset Filters")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.filter.reset();
                    this.clear_search(window, cx);
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                }))
                .into_any_element()
        });
        scroll = scroll.child(render_empty_card(
            AssetIconName::Layers,
            if app.filter.is_active() {
                "No epics match the current filters"
            } else {
                "No epics in this scope yet"
            },
            if app.filter.is_active() {
                "Try turning off Hide Closed or clearing active filters."
            } else {
                "Create an issue with type \"epic\" or attach child tasks to start tracking progress."
            },
            palette,
            reset_btn,
        ));
    } else {
        for (idx, epic_key) in epic_keys.iter().enumerate() {
            if let Some(card) = render_epic_card(
                app,
                idx,
                epic_key,
                show_project_dot,
                now,
                mono_font,
                palette,
                cx,
            ) {
                scroll = scroll.child(card);
            }
        }
    }

    scroll
}

#[allow(clippy::too_many_arguments)]
fn render_epic_card(
    app: &BeadboardApp,
    idx: usize,
    epic_key: &BeadKey,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> Option<impl IntoElement + use<>> {
    let bead = app.store.get_bead(epic_key)?;
    let computed = app.store.get_computed(epic_key);
    let category = app
        .store
        .index()
        .status_category(&epic_key.project_id, &bead.status);
    let is_closed = computed.is_some_and(|c| c.is_closed) || category == StatusCategory::Done;
    let is_blocked = computed.is_some_and(|c| c.is_blocked);
    let needs_you = computed.is_some_and(|c| c.needs_you);
    let blocked_children = computed.map_or(0, |c| c.blocked_children_count);
    let (closed_children, total_children) = epic_progress_counts(&app.store, epic_key);
    let pct = epic_completion_percent(closed_children, total_children);

    let status_style = palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
    let blocked_style = palette.status_style("blocked", None, true, false);
    let done_style = palette.status_style("closed", None, false, false);
    let priority_style = palette.priority_style(bead.priority, is_closed);
    let is_expanded = app.epics_state.expanded_epics.contains(epic_key);
    let is_selected = app.selected_bead.as_ref() == Some(epic_key);
    let chevron = if is_expanded { "▾" } else { "▸" };
    let project_dot = show_project_dot
        .then(|| project_dot_color(app, &epic_key.project_id, palette))
        .flatten();

    let bar_fill_color = if total_children > 0 && closed_children >= total_children {
        done_style.glyph_color
    } else if pct > 0 {
        palette.live_dot
    } else {
        palette.accent_primary
    };
    let bar_ratio = if total_children == 0 {
        0.0
    } else {
        (closed_children as f32 / total_children as f32).clamp(0.0, 1.0)
    };

    let toggle_key = epic_key.clone();
    let add_child_key = epic_key.clone();
    let open_tree_key = epic_key.clone();
    let epic_id = epic_key.id.clone();
    let epic_title = bead.title.clone();

    let children = sorted_epic_children(&app.store, epic_key);

    let mut card = div()
        .id(("epic-card", idx))
        .flex()
        .flex_none()
        .flex_col()
        .w_full()
        .min_w_0()
        .rounded(px(8.))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(if is_selected {
            palette.accent_primary
        } else {
            palette.border_subtle
        })
        .overflow_hidden();

    // Header + progress bar
    let header = div()
        .id(("epic-card-header", idx))
        .flex()
        .flex_col()
        .gap_2p5()
        .px_3p5()
        .py_3()
        .cursor_pointer()
        .hover(|s| s.bg(palette.bg_surface_hover))
        .on_click(cx.listener(move |this, _, window, cx| {
            if !this.epics_state.expanded_epics.remove(&toggle_key) {
                this.epics_state.expanded_epics.insert(toggle_key.clone());
            }
            this.inspector_visible = true;
            this.select_bead(Some(toggle_key.clone()), cx);
            this.focus_handle.focus(window, cx);
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .justify_between()
                .gap_3()
                .min_w_0()
                // Left: metadata + bold title
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .flex_none()
                                        .w(px(12.))
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(chevron),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(status_style.glyph_color)
                                        .child(status_style.glyph),
                                )
                                .when_some(project_dot, |this, dot| {
                                    this.child(
                                        div().flex_none().size(px(7.)).rounded_full().bg(dot),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_muted)
                                        .child(epic_id),
                                )
                                .child(priority_badge(priority_style, mono_font))
                                .when(blocked_children > 0, |this| {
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
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(blocked_style.pill_text)
                                            .child(format!("⊘ {blocked_children} blocked")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .pl(px(18.))
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_closed {
                                    palette.text_secondary
                                } else {
                                    palette.text_primary
                                })
                                .child(epic_title),
                        ),
                )
                // Right: quick actions (+ Add Child, Open in Tree)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            Button::new(("epic-add-child", idx))
                                .outline()
                                .small()
                                .icon(gpui_kit::component::IconName::Plus)
                                .label("Add Child")
                                .tooltip("Create a child task under this epic")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let prev_draft = this.saved_create_draft.take();
                                    let mut draft =
                                        CreateDraft::new(add_child_key.project_id.clone());
                                    draft.parent_epic = Some(add_child_key.id.clone());
                                    this.saved_create_draft = Some(draft);
                                    this.open_create_modal(true, window, cx);
                                    this.saved_create_draft = prev_draft;
                                })),
                        )
                        .child(
                            Button::new(("epic-open-tree", idx))
                                .ghost()
                                .small()
                                .icon(AssetIconName::FolderTree)
                                .label("Open in Tree")
                                .tooltip("Scope Tree View to this epic subtree")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.filter.epic_subtree_root = Some(open_tree_key.clone());
                                    this.expanded_nodes.insert(open_tree_key.clone());
                                    this.set_view(ActiveView::Tree, cx);
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                })),
                        ),
                ),
        )
        // Progress bar + completion summary
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .pl(px(18.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(6.))
                        .rounded_full()
                        .bg(palette.border_subtle)
                        .overflow_hidden()
                        .when(bar_ratio > 0.0, |this| {
                            this.child(
                                div()
                                    .h_full()
                                    .w(relative(bar_ratio))
                                    .rounded_full()
                                    .bg(bar_fill_color),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if total_children > 0 && closed_children >= total_children {
                            done_style.pill_text
                        } else {
                            palette.text_secondary
                        })
                        .child(format!("{pct}% · {closed_children}/{total_children}")),
                ),
        );

    card = card.child(header);

    // Expandable child list
    if is_expanded {
        let mut child_container = div()
            .flex()
            .flex_col()
            .w_full()
            .border_t_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_canvas);

        if children.is_empty() {
            child_container = child_container.child(
                div()
                    .px_4()
                    .py_3()
                    .pl(px(36.))
                    .text_size(px(12.5))
                    .text_color(palette.text_muted)
                    .child("No child issues yet — click Add Child to break this epic down."),
            );
        } else {
            for (child_idx, child_key) in children.iter().enumerate() {
                if let Some(row) = render_epic_child_row(
                    app, idx, child_idx, child_key, now, mono_font, palette, cx,
                ) {
                    child_container = child_container.child(row);
                }
            }
        }

        card = card.child(child_container);
    }

    Some(card)
}

#[allow(clippy::too_many_arguments)]
fn render_epic_child_row(
    app: &BeadboardApp,
    epic_idx: usize,
    child_idx: usize,
    child_key: &BeadKey,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> Option<impl IntoElement + use<>> {
    let bead = app.store.get_bead(child_key)?;
    let computed = app.store.get_computed(child_key);
    let category = app
        .store
        .index()
        .status_category(&child_key.project_id, &bead.status);
    let is_closed = computed.is_some_and(|c| c.is_closed) || category == StatusCategory::Done;
    let is_blocked = computed.is_some_and(|c| c.is_blocked);
    let needs_you = computed.is_some_and(|c| c.needs_you);
    let status_style = palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
    let priority_style = palette.priority_style(bead.priority, is_closed);
    let is_selected = app.selected_bead.as_ref() == Some(child_key);
    let age_ts = if bead.updated_at.trim().is_empty() {
        bead.created_at.as_deref().unwrap_or("")
    } else {
        bead.updated_at.as_str()
    };
    let relative_age = format_relative_age(age_ts, now);

    let click_key = child_key.clone();
    let child_id = child_key.id.clone();
    let child_title = bead.title.clone();

    Some(
        div()
            .id(("epic-child-row", epic_idx * 100_000 + child_idx))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3p5()
            .pl(px(34.))
            .py_1p5()
            .min_w_0()
            .border_t_1()
            .border_color(if child_idx == 0 {
                Hsla::transparent_black()
            } else {
                palette.border_subtle.alpha(0.6)
            })
            .bg(if is_selected {
                palette.bg_selected
            } else {
                Hsla::transparent_black()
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
                this.inspector_visible = true;
                this.select_bead(Some(click_key.clone()), cx);
                this.focus_handle.focus(window, cx);
            }))
            .when(is_selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(palette.accent_primary),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_size(px(12.))
                    .text_color(status_style.glyph_color)
                    .child(status_style.glyph),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(mono_font.clone())
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child(child_id),
            )
            .child(priority_badge(priority_style, mono_font))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(if is_closed {
                        palette.text_secondary
                    } else {
                        palette.text_primary
                    })
                    .child(child_title),
            )
            .when(!relative_age.is_empty(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .child(relative_age),
                )
            }),
    )
}

fn render_insights_tab(
    app: &BeadboardApp,
    metrics: &InsightsMetrics,
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut scroll = div()
        .id("insights-dashboard-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_4()
        .p_4();

    if app.config.projects.is_empty() {
        return scroll.child(render_empty_card(
            AssetIconName::ChartColumn,
            "No projects connected",
            "Add or scan a Beads repository to view issue metrics and velocity.",
            palette,
            None,
        ));
    }

    if metrics.total_issues == 0 {
        return scroll.child(render_empty_card(
            AssetIconName::ChartColumn,
            "No issues in this scope yet",
            "Create issues to populate KPI summaries, priority breakdown, and velocity charts.",
            palette,
            None,
        ));
    }

    // 1. Top KPI Summary Cards (4 equal-width cards)
    scroll = scroll.child(render_kpi_row(metrics, mono_font, palette));

    // 2. Status Distribution Stacked Bar
    scroll = scroll.child(render_status_distribution_card(metrics, mono_font, palette));

    // 3. Priority Breakdown (P0–P4) & Human vs Agent Split side-by-side
    scroll = scroll.child(
        div()
            .flex()
            .flex_none()
            .flex_row()
            .flex_wrap()
            .gap_3()
            .min_w_0()
            .child(render_priority_breakdown_card(metrics, mono_font, palette))
            .child(render_actor_split_card(metrics, mono_font, palette)),
    );

    // 4. Created vs Closed Velocity Bar Chart (14d / 30d)
    scroll = scroll.child(render_velocity_chart_card(metrics, mono_font, palette));

    // 5. Stale Issues (> 7 days untouched)
    scroll = scroll.child(render_stale_issues_card(
        app,
        &metrics.stale_issues,
        show_project_dot,
        now,
        mono_font,
        palette,
        cx,
    ));

    scroll
}

fn render_kpi_row(
    metrics: &InsightsMetrics,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let open_style = palette.status_style("open", None, false, false);
    let wip_style = palette.status_style("in_progress", None, false, false);
    let blocked_style = palette.status_style("blocked", None, true, false);
    let done_style = palette.status_style("closed", None, false, false);

    let active_total = metrics.total_issues.saturating_sub(metrics.closed);
    let wip_plus_blocked = metrics.in_progress + metrics.blocked;
    let completion_ratio = if metrics.total_issues == 0 {
        0.0
    } else {
        (metrics.closed as f32 / metrics.total_issues as f32).clamp(0.0, 1.0)
    };

    let open_subtext = if metrics.deferred > 0 {
        format!("{} deferred", metrics.deferred)
    } else {
        "Unblocked & ready".to_owned()
    };
    let wip_subtext = if metrics.needs_you > 0 {
        format!(
            "{} active · {} blocked · {} needs you",
            metrics.in_progress, metrics.blocked, metrics.needs_you
        )
    } else {
        format!(
            "{} active · {} blocked",
            metrics.in_progress, metrics.blocked
        )
    };

    div()
        .id("insights-kpi-row")
        .flex()
        .flex_none()
        .flex_row()
        .gap_3()
        .min_w_0()
        .child(kpi_card(
            "kpi-total",
            "Total Issues",
            metrics.total_issues.to_string(),
            format!("{active_total} active · {} closed", metrics.closed),
            palette.text_primary,
            None,
            mono_font,
            palette,
        ))
        .child(kpi_card(
            "kpi-open-ready",
            "Open / Ready",
            metrics.open_ready.to_string(),
            open_subtext,
            open_style.glyph_color,
            None,
            mono_font,
            palette,
        ))
        .child(kpi_card(
            "kpi-wip-blocked",
            "In Progress / Blocked",
            wip_plus_blocked.to_string(),
            wip_subtext,
            if metrics.blocked > 0 {
                blocked_style.glyph_color
            } else {
                wip_style.glyph_color
            },
            None,
            mono_font,
            palette,
        ))
        .child(kpi_card(
            "kpi-completion",
            "Completion Rate",
            format!("{}%", metrics.completion_percent),
            format!("{} of {} closed", metrics.closed, metrics.total_issues),
            done_style.glyph_color,
            Some((completion_ratio, done_style.glyph_color)),
            mono_font,
            palette,
        ))
}

#[allow(clippy::too_many_arguments)]
fn kpi_card(
    id: &'static str,
    title: &'static str,
    value: String,
    subtitle: String,
    accent: Hsla,
    progress_bar: Option<(f32, Hsla)>,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .p_3p5()
        .rounded(px(8.))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(title),
        )
        .child(
            div()
                .font_family(mono_font.clone())
                .text_size(px(24.))
                .line_height(px(28.))
                .font_weight(FontWeight::BOLD)
                .text_color(accent)
                .child(value),
        )
        .when_some(progress_bar, |this, (ratio, color)| {
            this.child(
                div()
                    .w_full()
                    .h(px(5.))
                    .rounded_full()
                    .bg(palette.border_subtle)
                    .overflow_hidden()
                    .when(ratio > 0.0, |track| {
                        track.child(div().h_full().w(relative(ratio)).rounded_full().bg(color))
                    }),
            )
        })
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(subtitle),
        )
}

fn render_status_distribution_card(
    metrics: &InsightsMetrics,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let total = metrics.total_issues.max(1) as f32;

    let mut bar = div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(14.))
        .rounded(px(6.))
        .bg(palette.border_subtle)
        .overflow_hidden();

    let mut legend = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_4()
        .gap_y_1p5();

    for bucket in &metrics.status_distribution {
        let style = status_bucket_style(palette, bucket.key);
        let pct = epic_completion_percent(bucket.count, metrics.total_issues);
        if bucket.count > 0 {
            let ratio = (bucket.count as f32 / total).clamp(0.0, 1.0);
            let seg_tooltip = format!("{}: {} ({pct}%)", bucket.label, bucket.count);
            bar = bar.child(
                div()
                    .id(SharedString::from(format!("status-seg-{}", bucket.key)))
                    .h_full()
                    .w(relative(ratio))
                    .bg(style.glyph_color)
                    .tooltip(move |window, cx| Tooltip::new(seg_tooltip.clone()).build(window, cx)),
            );
        }

        legend = legend.child(
            div()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(style.glyph_color)
                        .child(bucket.glyph),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette.text_secondary)
                        .child(bucket.label),
                )
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_muted)
                        .child(format!("{} ({pct}%)", bucket.count)),
                ),
        );
    }

    section_card(
        "insights-status-card",
        "Status Distribution",
        Some(format!("{} total", metrics.total_issues)),
        mono_font,
        palette,
    )
    .child(bar)
    .child(legend)
}

fn render_priority_breakdown_card(
    metrics: &InsightsMetrics,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let max_count = metrics
        .priority_breakdown
        .iter()
        .map(PriorityBucketCount::total)
        .max()
        .unwrap_or(1)
        .max(1) as f32;

    let done_style = palette.status_style("closed", None, false, false);

    let mut rows = div().flex().flex_col().gap_2();
    for bucket in &metrics.priority_breakdown {
        let active_style = palette.priority_style(bucket.priority, false);
        let active_color = if bucket.priority == 4 {
            palette.text_muted
        } else if bucket.priority == 0 {
            active_style.bg
        } else {
            active_style.text
        };
        let active_ratio = (bucket.active as f32 / max_count).clamp(0.0, 1.0);
        let closed_ratio = (bucket.closed as f32 / max_count).clamp(0.0, 1.0);

        rows = rows.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .w(px(30.))
                        .child(priority_badge(active_style, mono_font)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w_0()
                        .h(px(10.))
                        .rounded(px(4.))
                        .bg(palette.bg_surface_hover)
                        .overflow_hidden()
                        .when(active_ratio > 0.0, |track| {
                            track.child(div().h_full().w(relative(active_ratio)).bg(active_color))
                        })
                        .when(closed_ratio > 0.0, |track| {
                            track.child(
                                div()
                                    .h_full()
                                    .w(relative(closed_ratio))
                                    .bg(done_style.glyph_color.alpha(0.55)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(74.))
                        .text_right()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(format!("{} / {}", bucket.active, bucket.closed)),
                ),
        );
    }

    section_card(
        "insights-priority-card",
        "Priority Breakdown",
        Some("active / closed".to_owned()),
        mono_font,
        palette,
    )
    .flex_1()
    .min_w(px(280.))
    .child(rows)
}

fn render_actor_split_card(
    metrics: &InsightsMetrics,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let split = &metrics.actor_split;
    let total = split.total().max(1) as f32;
    let human_color = palette.accent_primary;
    let agent_color = palette
        .status_style("deferred", None, false, false)
        .glyph_color;
    let unassigned_color = palette.text_disabled;

    let human_pct = epic_completion_percent(split.human, split.total());
    let agent_pct = epic_completion_percent(split.agent, split.total());
    let unassigned_pct = epic_completion_percent(split.unassigned, split.total());

    let bar = div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(14.))
        .rounded(px(6.))
        .bg(palette.bg_surface_hover)
        .overflow_hidden()
        .when(split.human > 0, |this| {
            this.child(
                div()
                    .h_full()
                    .w(relative((split.human as f32 / total).clamp(0.0, 1.0)))
                    .bg(human_color),
            )
        })
        .when(split.agent > 0, |this| {
            this.child(
                div()
                    .h_full()
                    .w(relative((split.agent as f32 / total).clamp(0.0, 1.0)))
                    .bg(agent_color),
            )
        })
        .when(split.unassigned > 0, |this| {
            this.child(
                div()
                    .h_full()
                    .w(relative((split.unassigned as f32 / total).clamp(0.0, 1.0)))
                    .bg(unassigned_color),
            )
        });

    let rows = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(actor_legend_row(
            "👤 Human",
            split.human,
            human_pct,
            human_color,
            mono_font,
            palette,
        ))
        .child(actor_legend_row(
            "🤖 Agent",
            split.agent,
            agent_pct,
            agent_color,
            mono_font,
            palette,
        ))
        .when(split.unassigned > 0, |this| {
            this.child(actor_legend_row(
                "○ Unassigned",
                split.unassigned,
                unassigned_pct,
                unassigned_color,
                mono_font,
                palette,
            ))
        });

    section_card(
        "insights-actor-split-card",
        "Human vs Agent Split",
        Some(format!("{} beads", split.total())),
        mono_font,
        palette,
    )
    .flex_1()
    .min_w(px(260.))
    .child(bar)
    .child(rows)
}

fn actor_legend_row(
    label: &'static str,
    count: usize,
    pct: usize,
    color: Hsla,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(palette.text_primary)
                        .child(label),
                ),
        )
        .child(
            div()
                .font_family(mono_font.clone())
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(format!("{count} ({pct}%)")),
        )
}

fn render_velocity_chart_card(
    metrics: &InsightsMetrics,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let created_color = palette
        .status_style("in_progress", None, false, false)
        .glyph_color;
    let closed_color = palette
        .status_style("closed", None, false, false)
        .glyph_color;

    let max_val = metrics
        .velocity
        .iter()
        .map(|d| d.created.max(d.closed))
        .max()
        .unwrap_or(0)
        .max(1);
    let mid_val = max_val / 2;

    let bucket_count = metrics.velocity.len();
    let label_step = if bucket_count <= 14 { 2 } else { 5 };
    let bar_width = if bucket_count <= 14 { 8.0 } else { 4.5 };

    let net = metrics.velocity_closed_total as isize - metrics.velocity_created_total as isize;
    let net_label = if net >= 0 {
        format!("+{net} net")
    } else {
        format!("{net} net")
    };

    let legend = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(div().size(px(8.)).rounded(px(2.)).bg(created_color))
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(format!("Created {}", metrics.velocity_created_total)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(div().size(px(8.)).rounded(px(2.)).bg(closed_color))
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(format!("Closed {}", metrics.velocity_closed_total)),
                ),
        )
        .child(
            div()
                .font_family(mono_font.clone())
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if net >= 0 {
                    closed_color
                } else {
                    palette.warning_accent
                })
                .child(net_label),
        );

    let y_axis = div()
        .flex()
        .flex_none()
        .flex_col()
        .justify_between()
        .items_end()
        .w(px(26.))
        .h(px(VELOCITY_CHART_HEIGHT))
        .pb(px(1.))
        .font_family(mono_font.clone())
        .text_size(px(10.5))
        .text_color(palette.text_muted)
        .child(max_val.to_string())
        .child(if max_val > 1 {
            mid_val.to_string()
        } else {
            String::new()
        })
        .child("0");

    let mut bars_row = div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .h(px(VELOCITY_CHART_HEIGHT))
        .items_end()
        .justify_between()
        .gap(px(2.))
        .px_1()
        .border_l_1()
        .border_b_1()
        .border_color(palette.border_strong);

    let mut labels_row = div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap(px(2.))
        .pl(px(34.))
        .pr_1();

    for (idx, day) in metrics.velocity.iter().enumerate() {
        let created_h = bar_height_px(day.created, max_val);
        let closed_h = bar_height_px(day.closed, max_val);
        let tooltip_text = format!(
            "{}: {} created · {} closed",
            day.date.format("%Y-%m-%d"),
            day.created,
            day.closed
        );

        bars_row = bars_row.child(
            div()
                .id(("velocity-day", idx))
                .flex()
                .flex_row()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_end()
                .justify_center()
                .gap(px(2.))
                .rounded_t(px(3.))
                .hover(|s| s.bg(palette.bg_surface_hover))
                .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
                .child(
                    div()
                        .w(px(bar_width))
                        .h(px(created_h))
                        .rounded_t(px(2.))
                        .bg(if day.created > 0 {
                            created_color
                        } else {
                            Hsla::transparent_black()
                        }),
                )
                .child(div().w(px(bar_width)).h(px(closed_h)).rounded_t(px(2.)).bg(
                    if day.closed > 0 {
                        closed_color
                    } else {
                        Hsla::transparent_black()
                    },
                )),
        );

        let show_label = idx == 0 || idx + 1 == bucket_count || idx % label_step == 0;
        labels_row = labels_row.child(
            div()
                .flex_1()
                .min_w_0()
                .text_center()
                .font_family(mono_font.clone())
                .text_size(px(10.))
                .text_color(palette.text_muted)
                .child(if show_label {
                    day.label.clone()
                } else {
                    String::new()
                }),
        );
    }

    section_card(
        "insights-velocity-card",
        &format!(
            "Created vs Closed Velocity ({}d)",
            metrics.velocity_window_days
        ),
        None,
        mono_font,
        palette,
    )
    .child(legend)
    .child(
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(y_axis)
                    .child(bars_row),
            )
            .child(labels_row),
    )
}

fn bar_height_px(count: usize, max_val: usize) -> f32 {
    if count == 0 || max_val == 0 {
        return 0.0;
    }
    let raw = (count as f32 / max_val as f32) * (VELOCITY_CHART_HEIGHT - 8.0);
    raw.max(3.0)
}

fn render_stale_issues_card(
    app: &BeadboardApp,
    stale_issues: &[StaleIssueItem],
    show_project_dot: bool,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mut card = section_card(
        "insights-stale-card",
        "Stale Issues (> 7 days untouched)",
        Some(stale_issues.len().to_string()),
        mono_font,
        palette,
    );

    if stale_issues.is_empty() {
        let done_style = palette.status_style("closed", None, false, false);
        return card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .py_1()
                .text_size(px(12.5))
                .text_color(done_style.pill_text)
                .child(div().text_color(done_style.glyph_color).child("✓"))
                .child("No stale active issues — everything was touched within the last 7 days."),
        );
    }

    let warning_style = palette.status_style("blocked", None, true, false);
    let mut list = div().flex().flex_col().gap_1();
    let display_count = stale_issues.len().min(STALE_DISPLAY_LIMIT);

    for (idx, item) in stale_issues.iter().take(display_count).enumerate() {
        let category = app
            .store
            .index()
            .status_category(&item.key.project_id, &item.status);
        let computed = app.store.get_computed(&item.key);
        let is_blocked = computed.is_some_and(|c| c.is_blocked);
        let needs_you = computed.is_some_and(|c| c.needs_you);
        let status_style =
            palette.status_style(&item.status, Some(category), is_blocked, needs_you);
        let priority_style = palette.priority_style(item.priority, false);
        let project_dot = show_project_dot
            .then(|| project_dot_color(app, &item.key.project_id, palette))
            .flatten();
        let is_selected = app.selected_bead.as_ref() == Some(&item.key);
        let click_key = item.key.clone();
        let age_text = {
            let rel = format_relative_age(&item.updated_at, now);
            if rel.is_empty() {
                format!("{}d ago", item.age_days)
            } else {
                rel
            }
        };

        list = list.child(
            div()
                .id(("stale-issue-row", idx))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded(px(6.))
                .min_w_0()
                .bg(if is_selected {
                    palette.bg_selected
                } else {
                    Hsla::transparent_black()
                })
                .border_1()
                .border_color(if is_selected {
                    palette.accent_primary
                } else {
                    Hsla::transparent_black()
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
                    this.inspector_visible = true;
                    this.select_bead(Some(click_key.clone()), cx);
                    this.focus_handle.focus(window, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .w(px(14.))
                        .text_size(px(12.))
                        .text_color(status_style.glyph_color)
                        .child(status_style.glyph),
                )
                .when_some(project_dot, |this, dot| {
                    this.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                })
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(item.key.id.clone()),
                )
                .child(priority_badge(priority_style, mono_font))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(palette.text_primary)
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(warning_style.pill_bg)
                        .border_1()
                        .border_color(warning_style.pill_border)
                        .font_family(mono_font.clone())
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(warning_style.pill_text)
                        .child(age_text),
                ),
        );
    }

    card = card.child(list);

    if stale_issues.len() > display_count {
        card = card.child(
            div()
                .pt_1()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(format!(
                    "+ {} more stale issues",
                    stale_issues.len() - display_count
                )),
        );
    }

    card
}

fn section_card(
    id: &'static str,
    title: &str,
    meta: Option<String>,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .flex_col()
        .gap_3()
        .p_3p5()
        .rounded(px(8.))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border_subtle)
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(title.to_owned()),
                )
                .when_some(meta, |this, m| {
                    this.child(
                        div()
                            .font_family(mono_font.clone())
                            .text_size(px(11.5))
                            .text_color(palette.text_muted)
                            .child(m),
                    )
                }),
        )
}

fn render_empty_card(
    icon: AssetIconName,
    title: &str,
    description: &str,
    palette: &BeadPalette,
    action: Option<gpui_kit::AnyElement>,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_none()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .py_12()
        .px_6()
        .rounded(px(10.))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border_subtle)
        .child(Icon::new(icon).size(px(28.)).text_color(palette.text_muted))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(palette.text_muted)
                .child(description.to_owned()),
        )
        .when_some(action, |this, btn| this.child(div().pt_1().child(btn)))
}

fn priority_badge(style: PriorityStyle, mono_font: &SharedString) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px_1()
        .py(px(1.))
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

fn status_bucket_style(palette: &BeadPalette, key: &str) -> crate::ui::theme::StatusStyle {
    match key {
        "needs_you" => palette.status_style("needs_you", None, false, true),
        "blocked" => palette.status_style("blocked", None, true, false),
        "in_progress" => palette.status_style("in_progress", None, false, false),
        "deferred" => palette.status_style("deferred", None, false, false),
        "closed" => palette.status_style("closed", None, false, false),
        _ => palette.status_style("open", None, false, false),
    }
}

fn in_project_scope(scope: &ProjectScope, key: &BeadKey) -> bool {
    match scope {
        ProjectScope::AllProjects => true,
        ProjectScope::SingleProject(id) => key.project_id == *id,
    }
}

fn project_dot_color(app: &BeadboardApp, project_id: &str, palette: &BeadPalette) -> Option<Hsla> {
    app.config
        .project_by_id(project_id)
        .map(|cfg| palette.project_color(cfg.color).0)
}

fn is_epic_bead(store: &UnifiedStore, key: &BeadKey, bead: &Bead) -> bool {
    if bead
        .issue_type
        .as_deref()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("epic"))
    {
        return true;
    }
    if store
        .index()
        .parent_to_children
        .get(key)
        .is_some_and(|kids| !kids.is_empty())
    {
        return true;
    }
    bead.epic_total_children.is_some_and(|n| n > 0)
}

fn collect_scoped_epics(app: &BeadboardApp) -> Vec<BeadKey> {
    let mut filter = app.filter.clone();
    // Show all epics within the active scope/filters, ignoring any tree drill-down root.
    filter.epic_subtree_root = None;
    let keys = app
        .store
        .index()
        .query_keys(&filter, SortOrder::Priority, &app.config);
    keys.into_iter()
        .filter(|key| {
            app.store
                .get_bead(key)
                .is_some_and(|bead| is_epic_bead(&app.store, key, bead))
        })
        .collect()
}

fn epic_progress_counts(store: &UnifiedStore, epic_key: &BeadKey) -> (usize, usize) {
    if let Some((closed, total)) = store.get_computed(epic_key).and_then(|c| c.epic_progress) {
        return (closed, total);
    }
    if let Some(children) = store.index().parent_to_children.get(epic_key) {
        let closed = children
            .iter()
            .filter(|k| store.get_computed(k).is_some_and(|c| c.is_closed))
            .count();
        return (closed, children.len());
    }
    (0, 0)
}

fn sorted_epic_children(store: &UnifiedStore, epic_key: &BeadKey) -> Vec<BeadKey> {
    let mut children = store
        .index()
        .parent_to_children
        .get(epic_key)
        .cloned()
        .unwrap_or_default();
    children.sort_by(|a, b| {
        let ba = store.get_bead(a);
        let bb = store.get_bead(b);
        let pa = ba.map_or(u8::MAX, |x| x.priority);
        let pb = bb.map_or(u8::MAX, |x| x.priority);
        let ua = store.get_computed(a).and_then(|c| c.effective_updated_at);
        let ub = store.get_computed(b).and_then(|c| c.effective_updated_at);
        pa.cmp(&pb).then_with(|| ub.cmp(&ua)).then_with(|| a.cmp(b))
    });
    children
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::TimeZone;

    use super::*;
    use crate::beads::types::RawDep;
    use crate::config::{ProjectColor, ProjectConfig};

    fn make_config() -> AppConfig {
        AppConfig {
            projects: vec![
                ProjectConfig {
                    id: "alpha".into(),
                    name: "Alpha".into(),
                    path: PathBuf::from("/tmp/alpha"),
                    color: ProjectColor::Indigo,
                    pinned: false,
                    enabled: true,
                    prefix: Some("AL".into()),
                },
                ProjectConfig {
                    id: "beta".into(),
                    name: "Beta".into(),
                    path: PathBuf::from("/tmp/beta"),
                    color: ProjectColor::Emerald,
                    pinned: false,
                    enabled: true,
                    prefix: Some("BT".into()),
                },
            ],
            human_actor: Some("andrii".into()),
            human_allowlist: vec!["teammate".into()],
            ..Default::default()
        }
    }

    fn make_bead(id: &str, status: &str, priority: u8, created_at: &str, updated_at: &str) -> Bead {
        Bead {
            id: id.into(),
            title: format!("Issue {id}"),
            status: status.into(),
            priority,
            issue_type: Some("task".into()),
            created_at: Some(created_at.into()),
            updated_at: updated_at.into(),
            ..Default::default()
        }
    }

    #[test]
    fn epic_completion_percent_edge_cases() {
        assert_eq!(epic_completion_percent(0, 0), 0);
        assert_eq!(epic_completion_percent(0, 10), 0);
        assert_eq!(epic_completion_percent(1, 3), 33);
        assert_eq!(epic_completion_percent(2, 3), 67);
        assert_eq!(epic_completion_percent(16, 25), 64);
        assert_eq!(epic_completion_percent(5, 5), 100);
        assert_eq!(epic_completion_percent(8, 5), 100);
    }

    #[test]
    fn velocity_window_defaults_to_14_and_supports_30() {
        let mut state = EpicsInsightsState::default();
        assert_eq!(state.effective_velocity_window(), 14);
        state.velocity_window_days = 14;
        assert_eq!(state.effective_velocity_window(), 14);
        state.velocity_window_days = 30;
        assert_eq!(state.effective_velocity_window(), 30);
    }

    #[test]
    fn compute_insights_metrics_covers_status_priority_velocity_stale_and_actors() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let config = make_config();
        let mut store = UnifiedStore::new();

        // 1. Open ready, human owner, stale (10 days untouched), created 20d ago (outside 14d, inside 30d).
        let mut b_ready_stale = make_bead(
            "AL-1",
            "open",
            0,
            "2026-12-03T10:00:00Z",
            "2026-12-13T10:00:00Z",
        );
        b_ready_stale.owner = Some("Andrii".into());

        // 2. In progress, agent owner, fresh (2 days ago), created 3 days ago.
        let mut b_wip = make_bead(
            "AL-2",
            "in_progress",
            1,
            "2026-12-20T09:00:00Z",
            "2026-12-21T09:00:00Z",
        );
        b_wip.owner = Some("claude-agent".into());

        // 3. Blocked via dependency on AL-2, allowlisted human assignee, stale (8 days untouched).
        let mut b_blocked = make_bead(
            "AL-3",
            "open",
            1,
            "2026-12-10T09:00:00Z",
            "2026-12-15T09:00:00Z",
        );
        b_blocked.assignee = Some("teammate".into());
        b_blocked.dependencies.push(RawDep {
            depends_on_id: "AL-2".into(),
            dep_type: "blocks".into(),
            ..Default::default()
        });

        // 4. Needs You (`human` label), agent owner, exactly 7 days old (NOT > 7d stale).
        let mut b_needs_you = make_bead(
            "AL-4",
            "open",
            2,
            "2026-12-16T12:00:00Z",
            "2026-12-16T12:00:00Z",
        );
        b_needs_you.owner = Some("helium-worker".into());
        b_needs_you.labels.push("human".into());

        // 5. Deferred, old (30 days untouched) — must NOT show up in stale list.
        let b_deferred = make_bead(
            "AL-5",
            "deferred",
            3,
            "2026-11-20T12:00:00Z",
            "2026-11-23T12:00:00Z",
        );

        // 6. Closed, closed 2 days ago, P0.
        let mut b_closed = make_bead(
            "AL-6",
            "closed",
            0,
            "2026-12-18T08:00:00Z",
            "2026-12-21T18:00:00Z",
        );
        b_closed.closed_at = Some("2026-12-21T18:00:00Z".into());
        b_closed.owner = Some("andrii".into());

        store.upsert_project_snapshot(
            config.projects[0].clone(),
            vec![
                b_ready_stale,
                b_wip,
                b_blocked,
                b_needs_you,
                b_deferred,
                b_closed,
            ],
            Vec::new(),
            Vec::new(),
            now,
        );

        // Beta project issue — must be excluded when scoped to alpha.
        let mut beta_closed = make_bead(
            "BT-1",
            "closed",
            4,
            "2026-12-22T08:00:00Z",
            "2026-12-23T08:00:00Z",
        );
        beta_closed.closed_at = Some("2026-12-23T08:00:00Z".into());
        store.upsert_project_snapshot(
            config.projects[1].clone(),
            vec![beta_closed],
            Vec::new(),
            Vec::new(),
            now,
        );

        // Scoped to alpha with 14d velocity window
        let m14 = compute_insights_metrics(
            &store,
            &ProjectScope::SingleProject("alpha".into()),
            &config,
            14,
            now,
        );

        assert_eq!(m14.total_issues, 6);
        assert_eq!(m14.open_ready, 1);
        assert_eq!(m14.in_progress, 1);
        assert_eq!(m14.blocked, 1);
        assert_eq!(m14.needs_you, 1);
        assert_eq!(m14.deferred, 1);
        assert_eq!(m14.closed, 1);
        assert_eq!(m14.completion_percent, 17);
        assert_eq!(
            m14.status_distribution
                .iter()
                .map(|b| b.count)
                .sum::<usize>(),
            m14.total_issues
        );

        // Priority breakdown (P0: 1 active + 1 closed; P1: 2 active; P2: 1 active; P3: 1 active; P4: 0)
        assert_eq!(
            m14.priority_breakdown[0],
            PriorityBucketCount {
                priority: 0,
                active: 1,
                closed: 1
            }
        );
        assert_eq!(
            m14.priority_breakdown[1],
            PriorityBucketCount {
                priority: 1,
                active: 2,
                closed: 0
            }
        );
        assert_eq!(
            m14.priority_breakdown[2],
            PriorityBucketCount {
                priority: 2,
                active: 1,
                closed: 0
            }
        );
        assert_eq!(
            m14.priority_breakdown[3],
            PriorityBucketCount {
                priority: 3,
                active: 1,
                closed: 0
            }
        );
        assert_eq!(
            m14.priority_breakdown[4],
            PriorityBucketCount {
                priority: 4,
                active: 0,
                closed: 0
            }
        );

        // Velocity 14d: AL-2 (12/20), AL-3 (12/10), AL-4 (12/16), AL-6 (12/18) created in [12/10..=12/23]; AL-1 (12/03) & AL-5 (11/20) excluded.
        assert_eq!(m14.velocity_window_days, 14);
        assert_eq!(m14.velocity.len(), 14);
        assert_eq!(m14.velocity_created_total, 4);
        assert_eq!(m14.velocity_closed_total, 1);

        // Human vs agent split: human = AL-1, AL-3, AL-6 (3); agent = AL-2, AL-4 (2); unassigned = AL-5 (1).
        assert_eq!(
            m14.actor_split,
            ActorSplitCounts {
                human: 3,
                agent: 2,
                unassigned: 1,
            }
        );

        // Stale (>7d active, non-frozen): AL-1 (10d) and AL-3 (8d), sorted stalest first.
        let stale_ids: Vec<&str> = m14.stale_issues.iter().map(|s| s.key.id.as_str()).collect();
        assert_eq!(stale_ids, vec!["AL-1", "AL-3"]);
        assert_eq!(m14.stale_issues[0].age_days, 10);
        assert_eq!(m14.stale_issues[1].age_days, 8);

        // 30d window includes AL-1 (20d ago) too!
        let m30 = compute_insights_metrics(
            &store,
            &ProjectScope::SingleProject("alpha".into()),
            &config,
            30,
            now,
        );
        assert_eq!(m30.velocity_window_days, 30);
        assert_eq!(m30.velocity.len(), 30);
        assert_eq!(m30.velocity_created_total, 5);
        assert_eq!(m30.velocity_closed_total, 1);

        // AllProjects scope includes BT-1 as well.
        let m_all = compute_insights_metrics(&store, &ProjectScope::AllProjects, &config, 14, now);
        assert_eq!(m_all.total_issues, 7);
        assert_eq!(m_all.closed, 2);
        assert_eq!(m_all.velocity_closed_total, 2);
        assert_eq!(m_all.priority_breakdown[4].closed, 1);
    }
}
