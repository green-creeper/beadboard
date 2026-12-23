//! Collapsible multi-project sidebar (220px expanded ↔ 44px monogram rail).

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::{
    Context, FontFeatures, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, SharedString, StatefulInteractiveElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::beads::watcher::RepoHealth;
use crate::config::{ProjectConfig, ThemeMode};
use crate::store::ProjectScope;
use crate::ui::app_shell::{BeadboardApp, CHROME_ROW_1_HEIGHT};
use crate::ui::onboarding::prompt_scan_folder;
use crate::ui::state::ToastLevel;
use crate::ui::theme::BeadPalette;

const HEADER_HEIGHT: f32 = CHROME_ROW_1_HEIGHT;
const ROW_HEIGHT: f32 = 32.0;
const RAIL_TILE_SIZE: f32 = 28.0;

/// Partitioned sidebar projects with pinned and unpinned entries ordered alphabetically.
#[derive(Debug, PartialEq, Eq)]
struct PartitionedProjects<'a> {
    pinned: Vec<(usize, &'a ProjectConfig)>,
    unpinned: Vec<(usize, &'a ProjectConfig)>,
}

/// Render the left sidebar in either expanded (`220px`) or collapsed rail (`44px`) mode.
pub fn render_sidebar(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let partitioned = partition_projects(&app.config.projects);

    div()
        .id("beadboard-sidebar")
        .flex()
        .flex_col()
        .size_full()
        .bg(palette.bg_sidebar)
        .border_r_1()
        .border_color(palette.border_subtle)
        .overflow_hidden()
        .when(app.sidebar_collapsed, |this| {
            this.child(render_collapsed_rail(app, &partitioned, palette, cx))
        })
        .when(!app.sidebar_collapsed, |this| {
            this.child(render_expanded_sidebar(app, &partitioned, palette, cx))
        })
}

fn render_expanded_sidebar(
    app: &BeadboardApp,
    partitioned: &PartitionedProjects<'_>,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let counts = app.store.aggregate_counts();
    let all_selected = app.project_scope == ProjectScope::AllProjects;
    let has_projects = !app.config.projects.is_empty();
    let has_pinned = !partitioned.pinned.is_empty();

    let pinned_rows: Vec<_> = partitioned
        .pinned
        .iter()
        .map(|&(idx, project)| render_project_row(app, idx, project, palette, cx))
        .collect();
    let unpinned_rows: Vec<_> = partitioned
        .unpinned
        .iter()
        .map(|&(idx, project)| render_project_row(app, idx, project, palette, cx))
        .collect();

    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        // Header: brand mark (sidebar toggle lives in Top Row 1 left)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_start()
                .flex_none()
                .h(px(HEADER_HEIGHT))
                .px_2p5()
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
                                .text_size(px(15.))
                                .text_color(palette.accent_primary)
                                .child("◈"),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child("Beadboard"),
                        ),
                ),
        )
        // Scrollable project list
        .child(
            div()
                .id("sidebar-scroll-body")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .py_2()
                .gap_0p5()
                // All Projects row
                .child(
                    div()
                        .id("sidebar-all-projects")
                        .relative()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .gap_2()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .bg(if all_selected {
                            palette.bg_selected
                        } else {
                            Hsla::transparent_black()
                        })
                        .text_color(palette.text_primary)
                        .hover(|s| {
                            if all_selected {
                                s
                            } else {
                                s.bg(palette.bg_surface_hover)
                            }
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select_project_scope(ProjectScope::AllProjects, cx);
                        }))
                        .when(all_selected, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(5.))
                                    .bottom(px(5.))
                                    .w(px(2.))
                                    .rounded_r(px(2.))
                                    .bg(palette.accent_primary),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(if all_selected {
                                            palette.accent_primary
                                        } else {
                                            palette.text_secondary
                                        })
                                        .child("◈"),
                                )
                                .child(
                                    div()
                                        .font_weight(if all_selected {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .truncate()
                                        .child("All Projects"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .flex_none()
                                .gap_1p5()
                                .when(counts.needs_you > 0, |this| {
                                    this.child(render_needs_you_pill(counts.needs_you, palette))
                                })
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.text_muted)
                                        .font_features(tabular_nums())
                                        .child(format!("{}", counts.open)),
                                ),
                        ),
                )
                // Pinned Projects section
                .when(has_pinned, |this| {
                    this.child(render_section_header("PINNED", palette))
                        .children(pinned_rows)
                })
                // Unpinned Projects section
                .child(render_section_header("PROJECTS", palette))
                .when(!has_projects, |this| {
                    this.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child("No projects connected"),
                    )
                })
                .when(has_projects && unpinned_rows.is_empty(), |this| {
                    this.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child("All projects pinned"),
                    )
                })
                .children(unpinned_rows),
        )
        // Footer: + Add, Scan, Theme toggle
        .child(render_expanded_footer(app, palette, cx))
}

fn render_section_header(label: &'static str, palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .mt_2p5()
        .mb_0p5()
        .px_2()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_muted)
        .child(label)
}

fn render_project_row(
    app: &BeadboardApp,
    idx: usize,
    project: &ProjectConfig,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let project_id = project.id.clone();
    let pin_project_id = project.id.clone();
    let is_selected = app.project_scope == ProjectScope::SingleProject(project.id.clone());
    let is_pinned = project.pinned;
    let (dot_color, _) = palette.project_color(project.color);
    let proj_counts = app.store.project_counts(&project.id);
    let health = resolve_project_health(app, &project.id);
    let is_error = matches!(health, RepoHealth::Error(_));
    let row_group: SharedString = format!("sidebar-project-row-{idx}").into();
    let pin_tooltip: SharedString = if is_pinned {
        "Unpin project"
    } else {
        "Pin project"
    }
    .into();
    let health_tooltip: SharedString = project_health_tooltip(
        &project.name,
        &health,
        proj_counts.open,
        proj_counts.needs_you,
    )
    .into();

    div()
        .id(("sidebar-project", idx))
        .group(row_group.clone())
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .h(px(ROW_HEIGHT))
        .px_2()
        .gap_1p5()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .bg(if is_selected {
            palette.bg_selected
        } else {
            Hsla::transparent_black()
        })
        .text_color(palette.text_primary)
        .hover(|s| {
            if is_selected {
                s
            } else {
                s.bg(palette.bg_surface_hover)
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_project_scope(ProjectScope::SingleProject(project_id.clone()), cx);
        }))
        .when(is_selected, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(5.))
                    .bottom(px(5.))
                    .w(px(2.))
                    .rounded_r(px(2.))
                    .bg(palette.accent_primary),
            )
        })
        // Left: 8px deterministic color dot + truncated name
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(div().flex_none().size(px(8.)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .font_weight(if is_selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .truncate()
                        .child(project.name.clone()),
                ),
        )
        // Right: pin star (hover or pinned), shape-encoded health, Needs You pill, open count
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .gap_1()
                .child(
                    div()
                        .id(("sidebar-pin", idx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(16.))
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .text_color(if is_pinned {
                            palette.warning_accent
                        } else {
                            palette.text_muted
                        })
                        .opacity(if is_pinned { 0.85 } else { 0.0 })
                        .group_hover(row_group, |s| s.opacity(1.0))
                        .hover(|s| s.bg(palette.bg_surface).text_color(palette.warning_accent))
                        .tooltip(move |window, cx| Tooltip::new(pin_tooltip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.config.toggle_pin(&pin_project_id).is_some() {
                                if let Err(err) = this.config.save() {
                                    tracing::warn!(error = %err, "Failed to save config after pin toggle");
                                }
                                cx.notify();
                            }
                        }))
                        .child(if is_pinned {
                            IconName::StarFill
                        } else {
                            IconName::Star
                        }),
                )
                .child(
                    div()
                        .id(("sidebar-health", idx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_w(px(12.))
                        .tooltip(move |window, cx| {
                            Tooltip::new(health_tooltip.clone()).build(window, cx)
                        })
                        .child(render_health_indicator(&health, palette)),
                )
                .when(proj_counts.needs_you > 0, |this| {
                    this.child(render_needs_you_pill(proj_counts.needs_you, palette))
                })
                .when(!is_error, |this| {
                    this.child(
                        div()
                            .min_w(px(16.))
                            .flex()
                            .justify_end()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .font_features(tabular_nums())
                            .child(format!("{}", proj_counts.open)),
                    )
                }),
        )
}

fn render_expanded_footer(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let (theme_glyph, theme_tooltip) = theme_mode_meta(app.config.theme_mode);

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .px_2()
        .py_1p5()
        .gap_1()
        .border_t_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    Button::new("sidebar-add-project")
                        .ghost()
                        .small()
                        .text_size(px(12.5))
                        .icon(IconName::Plus)
                        .label("Add")
                        .tooltip("Add a Beads repository")
                        .on_click(cx.listener(|_, _, _, cx| {
                            prompt_add_project(cx);
                        })),
                )
                .child(
                    Button::new("sidebar-scan-projects")
                        .ghost()
                        .small()
                        .text_size(px(12.5))
                        .icon(gpui_kit::assets::IconName::FolderSearch)
                        .label("Scan")
                        .tooltip("Scan a folder for Beads repositories")
                        .on_click(cx.listener(|_, _, _, cx| {
                            prompt_scan_folder(cx);
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_0p5()
                .child(
                    div()
                        .id("sidebar-shortcut-help")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_secondary)
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new("Keyboard shortcuts (?)").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_shortcut_help(window, cx);
                        }))
                        .child("?"),
                )
                .child(
                    div()
                        .id("sidebar-theme-toggle")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(13.5))
                        .text_color(palette.text_secondary)
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .tooltip(move |window, cx| Tooltip::new(theme_tooltip).build(window, cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cycle_theme_mode(window, cx);
                        }))
                        .child(theme_glyph),
                ),
        )
}

fn render_collapsed_rail(
    app: &BeadboardApp,
    partitioned: &PartitionedProjects<'_>,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let agg_counts = app.store.aggregate_counts();
    let all_selected = app.project_scope == ProjectScope::AllProjects;
    let all_tooltip: SharedString = if agg_counts.needs_you > 0 {
        format!(
            "All Projects · {} open · {} needs you",
            agg_counts.open, agg_counts.needs_you
        )
    } else {
        format!("All Projects · {} open", agg_counts.open)
    }
    .into();
    let (theme_glyph, theme_tooltip) = theme_mode_meta(app.config.theme_mode);

    let tiles: Vec<_> = partitioned
        .pinned
        .iter()
        .chain(partitioned.unpinned.iter())
        .map(|&(idx, project)| {
            let project_id = project.id.clone();
            let is_selected = app.project_scope == ProjectScope::SingleProject(project.id.clone());
            let (dot_color, tint_bg) = palette.project_color(project.color);
            let monogram = project_monogram(project.prefix.as_deref(), &project.name);
            let proj_counts = app.store.project_counts(&project.id);
            let health = resolve_project_health(app, &project.id);
            let tile_tooltip: SharedString = project_health_tooltip(
                &project.name,
                &health,
                proj_counts.open,
                proj_counts.needs_you,
            )
            .into();

            div()
                .id(("rail-project", idx))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(RAIL_TILE_SIZE))
                .rounded(px(6.))
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .bg(tint_bg)
                .border_1()
                .border_color(if is_selected {
                    dot_color
                } else {
                    dot_color.alpha(0.30)
                })
                .text_color(dot_color)
                .hover(|s| s.border_color(dot_color))
                .tooltip(move |window, cx| Tooltip::new(tile_tooltip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_project_scope(ProjectScope::SingleProject(project_id.clone()), cx);
                }))
                .child(monogram)
                // Top-right 6px rose badge dot if needs_you > 0
                .when(proj_counts.needs_you > 0, |this| {
                    this.child(render_rail_needs_you_dot(palette))
                })
                // Bottom-right 6px corner health dot
                .child(render_rail_health_dot(&health, palette))
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .items_center()
        .size_full()
        .min_h_0()
        // Top brand mark aligned with center pane top row (toggle lives in Top Row 1 left)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .h(px(HEADER_HEIGHT))
                .w_full()
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(palette.accent_primary)
                        .child("◈"),
                ),
        )
        // All Projects tile + separator + project monogram stack
        .child(
            div()
                .id("rail-scroll-body")
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .py_2()
                .gap_1p5()
                .child(
                    div()
                        .id("rail-all-projects")
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .size(px(RAIL_TILE_SIZE))
                        .rounded(px(6.))
                        .text_xs()
                        .cursor_pointer()
                        .bg(if all_selected {
                            palette.bg_selected
                        } else {
                            palette.bg_surface
                        })
                        .border_1()
                        .border_color(if all_selected {
                            palette.accent_primary
                        } else {
                            palette.border_subtle
                        })
                        .text_color(if all_selected {
                            palette.accent_primary
                        } else {
                            palette.text_secondary
                        })
                        .hover(|s| s.border_color(palette.accent_primary))
                        .tooltip(move |window, cx| {
                            Tooltip::new(all_tooltip.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select_project_scope(ProjectScope::AllProjects, cx);
                        }))
                        .when(agg_counts.needs_you > 0, |this| {
                            this.child(render_rail_needs_you_dot(palette))
                        })
                        .child("◈"),
                )
                .when(!tiles.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_none()
                            .w(px(20.))
                            .h(px(1.))
                            .my_0p5()
                            .bg(palette.border_subtle),
                    )
                })
                .children(tiles),
        )
        // Bottom compact `?` shortcut help & Theme toggle
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .flex_none()
                .w_full()
                .py_1p5()
                .gap_1()
                .border_t_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .id("rail-shortcut-help")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_secondary)
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new("Keyboard shortcuts (?)").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_shortcut_help(window, cx);
                        }))
                        .child("?"),
                )
                .child(
                    div()
                        .id("rail-theme-toggle")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(13.5))
                        .text_color(palette.text_secondary)
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .tooltip(move |window, cx| Tooltip::new(theme_tooltip).build(window, cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cycle_theme_mode(window, cx);
                        }))
                        .child(theme_glyph),
                ),
        )
}

fn render_needs_you_pill(count: usize, palette: &BeadPalette) -> impl IntoElement + use<> {
    let style = palette.status_style("needs_you", None, false, true);
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .gap_0p5()
        .h(px(18.))
        .px_1p5()
        .rounded_full()
        .bg(style.pill_bg)
        .border_1()
        .border_color(style.pill_border)
        .text_color(style.pill_text)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular_nums())
        .child(div().size(px(5.)).rounded_full().bg(style.glyph_color))
        .child(format!("{count}"))
}

fn render_rail_needs_you_dot(palette: &BeadPalette) -> impl IntoElement + use<> {
    let style = palette.status_style("needs_you", None, false, true);
    div()
        .absolute()
        .top(px(-2.))
        .right(px(-2.))
        .size(px(7.))
        .rounded_full()
        .bg(style.glyph_color)
        .border_1()
        .border_color(palette.bg_sidebar)
}

fn render_rail_health_dot(health: &RepoHealth, palette: &BeadPalette) -> impl IntoElement + use<> {
    if matches!(health, RepoHealth::Error(_)) {
        return div()
            .absolute()
            .bottom(px(-4.))
            .right(px(-4.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(12.))
            .rounded_full()
            .bg(palette.bg_sidebar)
            .text_size(px(9.))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.error_accent)
            .child("⚠")
            .into_any_element();
    }

    let base = div()
        .absolute()
        .bottom(px(-2.))
        .right(px(-2.))
        .size(px(7.))
        .rounded_full()
        .border_1();

    match health {
        RepoHealth::Live => base
            .bg(palette.live_dot)
            .border_color(palette.bg_sidebar)
            .into_any_element(),
        RepoHealth::Syncing => base
            .bg(palette.bg_sidebar)
            .border_color(palette.accent_primary)
            .into_any_element(),
        RepoHealth::Polling { .. } => base
            .bg(palette.bg_sidebar)
            .border_color(palette.text_muted)
            .into_any_element(),
        RepoHealth::Error(_) => unreachable!(),
    }
}

fn render_health_indicator(health: &RepoHealth, palette: &BeadPalette) -> impl IntoElement + use<> {
    match health {
        RepoHealth::Live => div()
            .size(px(6.))
            .rounded_full()
            .bg(palette.live_dot)
            .into_any_element(),
        RepoHealth::Syncing => div()
            .size(px(7.))
            .rounded_full()
            .border_1()
            .border_color(palette.accent_primary)
            .bg(palette.accent_primary.alpha(0.15))
            .into_any_element(),
        RepoHealth::Polling { .. } => div()
            .text_size(px(10.))
            .text_color(palette.text_muted)
            .child("○")
            .into_any_element(),
        RepoHealth::Error(_) => div()
            .text_size(px(11.))
            .text_color(palette.error_accent)
            .child("⚠")
            .into_any_element(),
    }
}

fn resolve_project_health(app: &BeadboardApp, project_id: &str) -> RepoHealth {
    if app.is_project_loading(project_id) {
        return RepoHealth::Syncing;
    }
    app.store
        .project(project_id)
        .map(|s| s.health.clone())
        .unwrap_or(RepoHealth::Polling { reason: None })
}

fn project_health_tooltip(
    name: &str,
    health: &RepoHealth,
    open_count: usize,
    needs_you_count: usize,
) -> String {
    let status = match health {
        RepoHealth::Live => "Live".to_owned(),
        RepoHealth::Syncing => "Syncing".to_owned(),
        RepoHealth::Polling { reason: Some(r) } => format!("Polling ({r})"),
        RepoHealth::Polling { reason: None } => "Polling".to_owned(),
        RepoHealth::Error(msg) => format!("Error: {msg}"),
    };
    if needs_you_count > 0 {
        format!("{name} · {status} · {open_count} open · {needs_you_count} needs you")
    } else {
        format!("{name} · {status} · {open_count} open")
    }
}

fn theme_mode_meta(mode: ThemeMode) -> (&'static str, &'static str) {
    match mode {
        ThemeMode::Light => ("☀", "Theme: Light (click for Dark)"),
        ThemeMode::Dark => ("☾", "Theme: Dark (click for System)"),
        ThemeMode::System => ("◐", "Theme: System (click for Light)"),
    }
}

fn tabular_nums() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
}

fn prompt_add_project(cx: &mut Context<BeadboardApp>) {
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

/// Partition projects into pinned and unpinned lists, both sorted alphabetically by name.
fn partition_projects(projects: &[ProjectConfig]) -> PartitionedProjects<'_> {
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();

    for (idx, project) in projects.iter().enumerate() {
        if project.pinned {
            pinned.push((idx, project));
        } else {
            unpinned.push((idx, project));
        }
    }

    let cmp = |a: &(usize, &ProjectConfig), b: &(usize, &ProjectConfig)| {
        a.1.name
            .to_ascii_lowercase()
            .cmp(&b.1.name.to_ascii_lowercase())
            .then_with(|| a.1.id.cmp(&b.1.id))
    };
    pinned.sort_by(cmp);
    unpinned.sort_by(cmp);

    PartitionedProjects { pinned, unpinned }
}

/// Derive a compact 1–2 uppercase character monogram from a project's prefix or display name.
fn project_monogram(prefix: Option<&str>, name: &str) -> String {
    if let Some(raw_prefix) = prefix {
        let mut chars = raw_prefix
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase());
        match (chars.next(), chars.next()) {
            (Some(a), Some(b)) => return format!("{a}{b}"),
            (Some(a), None) => return a.to_string(),
            _ => {}
        }
    }

    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    if words.len() >= 2 {
        let a = words[0].chars().next().map(|c| c.to_ascii_uppercase());
        let b = words[1].chars().next().map(|c| c.to_ascii_uppercase());
        if let (Some(a), Some(b)) = (a, b) {
            return format!("{a}{b}");
        }
    }

    let mut chars = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase());
    match (chars.next(), chars.next()) {
        (Some(a), Some(b)) => format!("{a}{b}"),
        (Some(a), None) => a.to_string(),
        _ => "·".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::ProjectColor;

    fn make_project(id: &str, name: &str, pinned: bool) -> ProjectConfig {
        ProjectConfig {
            id: id.into(),
            name: name.into(),
            path: PathBuf::from(format!("/tmp/{id}")),
            color: ProjectColor::Indigo,
            pinned,
            enabled: true,
            prefix: None,
        }
    }

    #[test]
    fn project_monogram_prefers_prefix() {
        assert_eq!(project_monogram(Some("bb"), "Beadboard"), "BB");
        assert_eq!(project_monogram(Some("slam"), "Robot Stack"), "SL");
        assert_eq!(project_monogram(Some("x"), "Experimental"), "X");
        assert_eq!(project_monogram(Some("a-b"), "Other"), "AB");
        assert_eq!(project_monogram(Some("---"), "Bead Board"), "BB");
    }

    #[test]
    fn project_monogram_from_multi_word_name() {
        assert_eq!(project_monogram(None, "Bead Board"), "BB");
        assert_eq!(project_monogram(None, "my-cool-repo"), "MC");
        assert_eq!(project_monogram(None, "robot_slam_v2"), "RS");
        assert_eq!(project_monogram(None, "alpha.beta"), "AB");
    }

    #[test]
    fn project_monogram_from_single_word_name() {
        assert_eq!(project_monogram(None, "SLAM"), "SL");
        assert_eq!(project_monogram(None, "beadboard"), "BE");
        assert_eq!(project_monogram(None, "a"), "A");
    }

    #[test]
    fn project_monogram_empty_fallback() {
        assert_eq!(project_monogram(None, ""), "·");
        assert_eq!(project_monogram(None, "   ---   "), "·");
        assert_eq!(project_monogram(Some(""), "   "), "·");
    }

    #[test]
    fn partition_projects_splits_pinned_and_sorts_alphabetically() {
        let projects = vec![
            make_project("zeta", "zeta", false),
            make_project("slam", "SLAM", true),
            make_project("alpha", "Alpha", false),
            make_project("bb", "Beadboard", true),
            make_project("middle", "middle-repo", false),
        ];

        let partitioned = partition_projects(&projects);

        let pinned_ids: Vec<&str> = partitioned
            .pinned
            .iter()
            .map(|(_, p)| p.id.as_str())
            .collect();
        let unpinned_ids: Vec<&str> = partitioned
            .unpinned
            .iter()
            .map(|(_, p)| p.id.as_str())
            .collect();

        assert_eq!(pinned_ids, vec!["bb", "slam"]);
        assert_eq!(unpinned_ids, vec!["alpha", "middle", "zeta"]);

        // Original indices are preserved for stable GPUI element IDs.
        assert_eq!(partitioned.pinned[0].0, 3);
        assert_eq!(partitioned.pinned[1].0, 1);
        assert_eq!(partitioned.unpinned[0].0, 2);
        assert_eq!(partitioned.unpinned[1].0, 4);
        assert_eq!(partitioned.unpinned[2].0, 0);
    }

    #[test]
    fn partition_projects_handles_empty_and_ties() {
        assert_eq!(
            partition_projects(&[]),
            PartitionedProjects {
                pinned: vec![],
                unpinned: vec![],
            }
        );

        let ties = vec![
            make_project("app-b", "App", false),
            make_project("app-a", "app", false),
        ];
        let partitioned = partition_projects(&ties);
        assert!(partitioned.pinned.is_empty());
        let ids: Vec<&str> = partitioned
            .unpinned
            .iter()
            .map(|(_, p)| p.id.as_str())
            .collect();
        assert_eq!(ids, vec!["app-a", "app-b"]);
    }
}
