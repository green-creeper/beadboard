//! Interactive GPUI `Canvas` Dependency Graph view (View 4).
//!
//! Renders the cycle-safe Sugiyama DAG from [`crate::store::layout`] with smooth cubic Bezier
//! edges, cross-project dashed strokes, hover blocker-chain dimming, pan/zoom controls, a floating
//! bottom-left HUD, and cycle-safe port-to-port `blocks` edge creation.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::{
    Bounds, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, PathBuilder, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};

use crate::beads::types::BeadKey;
use crate::store::ProjectScope;
use crate::store::layout::{
    DagLayout, GraphEdgeKind, GraphScope, LayoutDirection, LayoutEdge, LayoutNode,
    compute_dag_layout, highlight_sets, would_create_cycle,
};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ToastLevel;
use crate::ui::theme::BeadPalette;

pub const MIN_ZOOM: f32 = 0.08;
pub const MAX_ZOOM: f32 = 2.0;
/// Threshold below which nodes render as minimal status-tinted LOD pills and connector ports stay hidden.
pub const LOD_ZOOM_THRESHOLD: f32 = 0.40;
const ZOOM_STEP: f32 = 0.15;
const INITIAL_PAN_X: f32 = 16.0;
const INITIAL_PAN_Y: f32 = 16.0;
const GRID_STEP: f32 = 24.0;
const MAX_GRID_DOTS: usize = 1200;
const CHROME_TOP_HEIGHT: f32 = 74.0;
const SIDEBAR_EXPANDED_EST: f32 = 220.0;
const SIDEBAR_RAIL_EST: f32 = 44.0;
const INSPECTOR_EST: f32 = 380.0;

/// UI scope selector for the dependency graph HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GraphScopeMode {
    #[default]
    All,
    OpenOnly,
    SelectedSubgraph,
}

impl GraphScopeMode {
    /// Convert this HUD mode and the active selection into a layout [`GraphScope`].
    pub fn to_layout_scope(self, selected: Option<&BeadKey>) -> GraphScope {
        match self {
            Self::All => GraphScope::All,
            Self::OpenOnly => GraphScope::OpenOnly,
            Self::SelectedSubgraph => match selected {
                Some(key) => GraphScope::SelectedSubgraph(key.clone()),
                None => GraphScope::All,
            },
        }
    }
}

/// Persistent pan, zoom, layout, hover, and port-linking state for the Dependency Graph view.
#[derive(Clone, Debug, Default)]
pub struct GraphViewState {
    pub pan_x: f32,
    pub pan_y: f32,
    /// Current zoom factor. `0.0` (the `Default` value) is treated as `1.0`.
    pub zoom: f32,
    pub direction: LayoutDirection,
    pub scope: GraphScopeMode,
    pub hovered_node: Option<BeadKey>,
    /// Active pan gesture snapshot: `(pointer_start_x, pointer_start_y, pan_start_x, pan_start_y)`.
    pub pan_drag_origin: Option<(f32, f32, f32, f32)>,
    /// Source node when creating a new `blocks` edge (`connecting_from` blocks target).
    pub connecting_from: Option<BeadKey>,
    /// Candidate target node currently hovered during port-to-port linking.
    pub connecting_hover_target: Option<BeadKey>,
    /// Tracks whether the user has manually panned or zoomed away from the initial origin.
    has_viewport_override: bool,
    /// When `true`, the next painted graph frame automatically fits and centers the layout
    /// using the real measured canvas bounds (set when jumping to a subgraph from Inspector).
    pub pending_auto_fit: bool,
    /// Actual painted `(width, height)` of the graph canvas measured during prepaint.
    pub last_canvas_bounds: Rc<Cell<Option<(f32, f32)>>>,
    /// Actual painted `(origin_x, origin_y)` of the graph canvas measured during prepaint.
    pub last_canvas_origin: Rc<Cell<Option<(f32, f32)>>>,
}

impl GraphViewState {
    /// Return the active zoom factor, treating `0.0` (or non-finite values) as `1.0`
    /// and clamping to `MIN_ZOOM..=MAX_ZOOM`.
    pub fn effective_zoom(&self) -> f32 {
        if self.zoom <= 0.0 || !self.zoom.is_finite() {
            1.0
        } else {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        }
    }

    /// Return the effective pan offset, giving fresh views a small breathing margin.
    pub fn effective_pan(&self) -> (f32, f32) {
        if !self.has_viewport_override && self.pan_x == 0.0 && self.pan_y == 0.0 && self.zoom == 0.0
        {
            (INITIAL_PAN_X, INITIAL_PAN_Y)
        } else {
            (self.pan_x, self.pan_y)
        }
    }

    /// Set pan coordinates explicitly and mark the viewport as user-positioned.
    pub fn set_pan(&mut self, x: f32, y: f32) {
        self.pan_x = x;
        self.pan_y = y;
        self.has_viewport_override = true;
    }

    /// Set the zoom factor clamped to `MIN_ZOOM..=MAX_ZOOM`.
    pub fn set_zoom(&mut self, next: f32) {
        let clamped = if next.is_finite() {
            next.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        };
        self.zoom = clamped;
        self.has_viewport_override = true;
    }

    /// Zoom multiplicatively around a canvas-local anchor point so the point under the cursor
    /// remains visually stationary.
    pub fn zoom_by(&mut self, factor: f32, anchor_x: f32, anchor_y: f32) {
        let old_zoom = self.effective_zoom();
        let (old_pan_x, old_pan_y) = self.effective_pan();
        let new_zoom = (old_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (new_zoom - old_zoom).abs() < f32::EPSILON {
            return;
        }
        let world_x = (anchor_x - old_pan_x) / old_zoom;
        let world_y = (anchor_y - old_pan_y) / old_zoom;
        self.zoom = new_zoom;
        self.pan_x = anchor_x - world_x * new_zoom;
        self.pan_y = anchor_y - world_y * new_zoom;
        self.has_viewport_override = true;
    }

    /// Center and scale `bounds_w x bounds_h` comfortably inside a `view_w x view_h` viewport.
    pub fn fit_to_view(&mut self, bounds_w: f32, bounds_h: f32, view_w: f32, view_h: f32) {
        if bounds_w <= 0.0 || bounds_h <= 0.0 || view_w <= 0.0 || view_h <= 0.0 {
            self.pan_x = INITIAL_PAN_X;
            self.pan_y = INITIAL_PAN_Y;
            self.zoom = 1.0;
            self.has_viewport_override = true;
            return;
        }

        let pad = 32.0;
        let avail_w = (view_w - pad * 2.0).max(120.0);
        let avail_h = (view_h - pad * 2.0).max(120.0);
        let raw_zoom = (avail_w / bounds_w).min(avail_h / bounds_h);
        let zoom = raw_zoom.clamp(MIN_ZOOM, MAX_ZOOM).min(1.15);

        self.zoom = zoom;
        self.pan_x = (view_w - bounds_w * zoom) * 0.5;
        self.pan_y = (view_h - bounds_h * zoom) * 0.5;
        self.has_viewport_override = true;
    }

    /// Cancel an active port-to-port linking gesture.
    pub fn cancel_connecting(&mut self) {
        self.connecting_from = None;
        self.connecting_hover_target = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HighlightRole {
    Normal,
    Focus,
    Upstream,
    Downstream,
    Dimmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgePaintStyle {
    Normal,
    Upstream,
    Downstream,
    Incident,
    Dimmed,
}

#[derive(Clone, Debug)]
struct CanvasEdgeSpec {
    from_x: f32,
    from_y: f32,
    from_w: f32,
    from_h: f32,
    to_x: f32,
    to_y: f32,
    to_w: f32,
    to_h: f32,
    kind: GraphEdgeKind,
    is_cross_project: bool,
    style: EdgePaintStyle,
}

#[derive(Clone, Debug)]
struct PreviewEdgeSpec {
    from_x: f32,
    from_y: f32,
    from_w: f32,
    from_h: f32,
    to_x: f32,
    to_y: f32,
    to_h: f32,
    would_cycle: bool,
}

/// Render the interactive GPUI `Canvas` Dependency Graph view (View 4).
pub fn render_graph_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let index = app.store.index();
    let visible_keys = index.query_keys(&app.filter, app.sort, &app.config);
    let awaiting_subgraph_selection =
        app.graph_state.scope == GraphScopeMode::SelectedSubgraph && app.selected_bead.is_none();

    let layout = if awaiting_subgraph_selection {
        DagLayout::default()
    } else {
        let layout_scope = app
            .graph_state
            .scope
            .to_layout_scope(app.selected_bead.as_ref());
        compute_dag_layout(
            index,
            &visible_keys,
            &layout_scope,
            app.graph_state.direction,
        )
    };

    let zoom = app.graph_state.effective_zoom();
    let (pan_x, pan_y) = app.graph_state.effective_pan();
    let direction = app.graph_state.direction;
    let scope_mode = app.graph_state.scope;
    let hovered_node = app.graph_state.hovered_node.clone();
    let connecting_from = app.graph_state.connecting_from.clone();
    let connecting_hover_target = app.graph_state.connecting_hover_target.clone();
    let is_panning = app.graph_state.pan_drag_origin.is_some();
    let show_project_bar = matches!(app.project_scope, ProjectScope::AllProjects);
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

    let (upstream_set, downstream_set) = match hovered_node.as_ref() {
        Some(focus) if connecting_from.is_none() => highlight_sets(index, focus),
        _ => (HashSet::new(), HashSet::new()),
    };

    let node_map: HashMap<&BeadKey, &LayoutNode> =
        layout.nodes.iter().map(|n| (&n.key, n)).collect();

    let canvas_edges: Vec<CanvasEdgeSpec> = layout
        .edges
        .iter()
        .filter_map(|edge| {
            let from = node_map.get(&edge.from)?;
            let to = node_map.get(&edge.to)?;
            let style = classify_edge_style(
                edge,
                hovered_node.as_ref().filter(|_| connecting_from.is_none()),
                &upstream_set,
                &downstream_set,
            );
            Some(CanvasEdgeSpec {
                from_x: from.x,
                from_y: from.y,
                from_w: from.width,
                from_h: from.height,
                to_x: to.x,
                to_y: to.y,
                to_w: to.width,
                to_h: to.height,
                kind: edge.kind,
                is_cross_project: edge.is_cross_project,
                style,
            })
        })
        .collect();

    let preview_edge = match (connecting_from.as_ref(), connecting_hover_target.as_ref()) {
        (Some(src), Some(dst)) if src != dst => {
            if let (Some(from), Some(to)) = (node_map.get(src), node_map.get(dst)) {
                Some(PreviewEdgeSpec {
                    from_x: from.x,
                    from_y: from.y,
                    from_w: from.width,
                    from_h: from.height,
                    to_x: to.x,
                    to_y: to.y,
                    to_h: to.height,
                    would_cycle: would_create_cycle(index, src, dst),
                })
            } else {
                None
            }
        }
        _ => None,
    };

    let canvas_palette = *palette;
    let last_bounds_cell = app.graph_state.last_canvas_bounds.clone();
    let last_origin_cell = app.graph_state.last_canvas_origin.clone();
    let pending_auto_fit = app.graph_state.pending_auto_fit && !layout.nodes.is_empty();
    let fit_bounds_w = layout.bounds_width;
    let fit_bounds_h = layout.bounds_height;
    let entity_for_fit = cx.entity().clone();
    let edge_layer = canvas(
        move |bounds, window, cx| {
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            if w > 0.0 && h > 0.0 {
                last_bounds_cell.set(Some((w, h)));
                last_origin_cell.set(Some((bounds.origin.x.as_f32(), bounds.origin.y.as_f32())));
                if pending_auto_fit {
                    let entity = entity_for_fit.clone();
                    window.defer(cx, move |window, cx| {
                        entity.update(cx, |app, cx| {
                            if app.graph_state.pending_auto_fit {
                                app.graph_state.pending_auto_fit = false;
                                app.graph_state
                                    .fit_to_view(fit_bounds_w, fit_bounds_h, w, h);
                                cx.notify();
                            }
                        });
                        window.refresh();
                    });
                }
            }
        },
        move |bounds, _prepaint, window, _cx| {
            paint_dot_grid(bounds, pan_x, pan_y, zoom, &canvas_palette, window);

            // Paint dimmed/normal edges first, then illuminated chains on top.
            for pass in 0..2 {
                for edge in &canvas_edges {
                    let is_highlighted = matches!(
                        edge.style,
                        EdgePaintStyle::Upstream
                            | EdgePaintStyle::Downstream
                            | EdgePaintStyle::Incident
                    );
                    if (pass == 0 && is_highlighted) || (pass == 1 && !is_highlighted) {
                        continue;
                    }
                    paint_layout_edge(
                        bounds,
                        edge,
                        pan_x,
                        pan_y,
                        zoom,
                        direction,
                        &canvas_palette,
                        window,
                    );
                }
            }

            if let Some(ref preview) = preview_edge {
                paint_preview_edge(bounds, preview, pan_x, pan_y, zoom, &canvas_palette, window);
            }
        },
    )
    .size_full();

    let mut node_elements = Vec::with_capacity(layout.nodes.len());
    for node in &layout.nodes {
        let Some(bead) = index.get_bead(&node.key) else {
            continue;
        };
        let computed = index.get_computed(&node.key);
        let category = index.status_category(&node.key.project_id, &bead.status);
        let is_closed = computed.is_some_and(|c| c.is_closed);
        let is_blocked = computed.is_some_and(|c| c.is_blocked);
        let needs_you = computed.is_some_and(|c| c.needs_you);
        let status_style =
            palette.status_style(&bead.status, Some(category), is_blocked, needs_you);
        let priority_style = palette.priority_style(bead.priority, is_closed);
        let project_dot_color = app
            .config
            .project_by_id(&node.key.project_id)
            .map(|p| palette.project_color(p.color).0);
        let is_selected = app.selected_bead.as_ref() == Some(&node.key);
        let is_hovered = hovered_node.as_ref() == Some(&node.key);
        let is_source = connecting_from.as_ref() == Some(&node.key);
        let is_hover_target = connecting_from.is_some()
            && connecting_hover_target.as_ref() == Some(&node.key)
            && !is_source;
        let target_would_cycle = if is_hover_target {
            connecting_from
                .as_ref()
                .is_some_and(|src| would_create_cycle(index, src, &node.key))
        } else {
            false
        };

        let highlight_role = if connecting_from.is_some() {
            HighlightRole::Normal
        } else if let Some(ref focus) = hovered_node {
            if focus == &node.key {
                HighlightRole::Focus
            } else if upstream_set.contains(&node.key) {
                HighlightRole::Upstream
            } else if downstream_set.contains(&node.key) {
                HighlightRole::Downstream
            } else {
                HighlightRole::Dimmed
            }
        } else {
            HighlightRole::Normal
        };

        let ctx = NodeCardCtx {
            node,
            title: SharedString::from(bead.title.clone()),
            status_style,
            priority_style,
            project_dot_color,
            show_project_bar,
            is_closed,
            is_selected,
            is_hovered,
            is_source,
            is_hover_target,
            target_would_cycle,
            is_connecting_mode: connecting_from.is_some(),
            connecting_source_id: connecting_from.as_ref().map(|k| k.id.clone()),
            highlight_role,
            pan_x,
            pan_y,
            zoom,
            palette,
            mono_font: &mono_font,
        };
        node_elements.push(render_node_card(ctx, cx));
    }

    let bounds_w = layout.bounds_width;
    let bounds_h = layout.bounds_height;
    let is_empty = layout.nodes.is_empty();
    let zoom_pct = (zoom * 100.0).round() as i32;
    let node_count = layout.nodes.len();
    let edge_count = layout.edges.len();

    let mut root = div()
        .id("dependency-graph-canvas")
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .bg(palette.bg_canvas)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &gpui_kit::MouseDownEvent, _window, cx| {
                if this.graph_state.connecting_from.is_some() {
                    this.graph_state.cancel_connecting();
                    cx.notify();
                    return;
                }
                let (pan_x, pan_y) = this.graph_state.effective_pan();
                this.graph_state.pan_drag_origin = Some((
                    event.position.x.as_f32(),
                    event.position.y.as_f32(),
                    pan_x,
                    pan_y,
                ));
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _event: &gpui_kit::MouseDownEvent, _window, cx| {
                if this.graph_state.connecting_from.is_some() {
                    this.graph_state.cancel_connecting();
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(
            cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _window, cx| {
                let Some((start_x, start_y, pan_start_x, pan_start_y)) =
                    this.graph_state.pan_drag_origin
                else {
                    return;
                };
                if !event.dragging() {
                    this.graph_state.pan_drag_origin = None;
                    cx.notify();
                    return;
                }
                let next_x = pan_start_x + (event.position.x.as_f32() - start_x);
                let next_y = pan_start_y + (event.position.y.as_f32() - start_y);
                this.graph_state.set_pan(next_x, next_y);
                cx.notify();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event: &gpui_kit::MouseUpEvent, _window, cx| {
                if this.graph_state.pan_drag_origin.take().is_some() {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _event: &gpui_kit::MouseUpEvent, _window, cx| {
                if this.graph_state.pan_drag_origin.take().is_some() {
                    cx.notify();
                }
            }),
        )
        .on_scroll(
            cx.listener(|this, event: &gpui_kit::ScrollEvent, _window, cx| {
                let delta = event.delta.pixel_delta(px(28.0));
                if event.modifiers.platform || event.modifiers.control {
                    let dy = delta.y.as_f32();
                    if dy.abs() < 0.01 {
                        return;
                    }
                    let factor = (1.0 + dy * 0.004).clamp(0.75, 1.35);
                    let (ax, ay) = canvas_local_point(
                        this,
                        event.position.x.as_f32(),
                        event.position.y.as_f32(),
                    );
                    this.graph_state.zoom_by(factor, ax, ay);
                } else {
                    let (pan_x, pan_y) = this.graph_state.effective_pan();
                    this.graph_state
                        .set_pan(pan_x + delta.x.as_f32(), pan_y + delta.y.as_f32());
                }
                cx.notify();
            }),
        )
        .on_pinch(
            cx.listener(|this, event: &gpui_kit::PinchEvent, _window, cx| {
                let factor = (1.0 + event.delta).clamp(0.5, 1.5);
                let (ax, ay) =
                    canvas_local_point(this, event.position.x.as_f32(), event.position.y.as_f32());
                this.graph_state.zoom_by(factor, ax, ay);
                cx.notify();
            }),
        );

    if is_panning {
        root = root.cursor_grabbing();
    } else if connecting_from.is_some() {
        root = root.cursor_crosshair();
    } else {
        root = root.cursor_grab();
    }

    root.child(edge_layer)
        .children(node_elements)
        .when(is_empty, |this| {
            this.child(render_empty_state(
                awaiting_subgraph_selection,
                scope_mode,
                palette,
                cx,
            ))
        })
        .when_some(connecting_from, |this, src| {
            this.child(render_linking_banner(&src, palette, &mono_font, cx))
        })
        .child(render_hud(
            bounds_w, bounds_h, zoom_pct, direction, scope_mode, node_count, edge_count, palette,
            &mono_font, cx,
        ))
}

struct NodeCardCtx<'a> {
    node: &'a LayoutNode,
    title: SharedString,
    status_style: crate::ui::theme::StatusStyle,
    priority_style: crate::ui::theme::PriorityStyle,
    project_dot_color: Option<Hsla>,
    show_project_bar: bool,
    is_closed: bool,
    is_selected: bool,
    is_hovered: bool,
    is_source: bool,
    is_hover_target: bool,
    target_would_cycle: bool,
    is_connecting_mode: bool,
    connecting_source_id: Option<String>,
    highlight_role: HighlightRole,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    palette: &'a BeadPalette,
    mono_font: &'a SharedString,
}

fn render_node_card(
    ctx: NodeCardCtx<'_>,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let palette = ctx.palette;
    let zoom = ctx.zoom;
    let left = ctx.pan_x + ctx.node.x * zoom;
    let top = ctx.pan_y + ctx.node.y * zoom;
    let w = ctx.node.width * zoom;
    let h = ctx.node.height * zoom;
    let is_lod = zoom < LOD_ZOOM_THRESHOLD;
    let port_size = (12.0 * zoom).clamp(6.0, 14.0);
    let port_offset = port_size * 0.5;
    let show_compact = zoom < 0.56;
    let show_right_port =
        (ctx.is_hovered || ctx.is_connecting_mode) && (!is_lod || ctx.is_connecting_mode);
    let pad_x = (10.0 * zoom).clamp(3.0, 12.0);
    let pad_y = (7.0 * zoom).clamp(2.0, 9.0);
    let id_font = (10.5 * zoom).clamp(6.5, 12.0);
    let title_font = (12.0 * zoom).clamp(7.0, 13.5);
    let radius = if is_lod {
        (h * 0.32).clamp(2.0, 5.0)
    } else {
        (6.0 * zoom).clamp(3.0, 8.0)
    };

    let (upstream_accent, downstream_accent) = chain_highlight_colors(palette);

    let (bg, border_color, border_width, opacity) = if ctx.is_hover_target && ctx.target_would_cycle
    {
        (
            palette
                .edge_cycle_error
                .alpha(if palette.is_dark { 0.16 } else { 0.08 }),
            palette.edge_cycle_error,
            2.0,
            1.0,
        )
    } else if ctx.is_hover_target {
        (
            palette
                .live_dot
                .alpha(if palette.is_dark { 0.14 } else { 0.08 }),
            palette.live_dot,
            2.0,
            1.0,
        )
    } else if ctx.is_source {
        (palette.bg_selected, palette.accent_primary, 2.0, 1.0)
    } else {
        match ctx.highlight_role {
            HighlightRole::Focus => (palette.bg_selected, palette.accent_primary, 2.0, 1.0),
            HighlightRole::Upstream => (palette.bg_surface, upstream_accent, 1.5, 1.0),
            HighlightRole::Downstream => (palette.bg_surface, downstream_accent, 1.5, 1.0),
            HighlightRole::Dimmed => (palette.bg_surface, palette.border_subtle, 1.0, 0.20),
            HighlightRole::Normal => {
                if ctx.is_selected {
                    (palette.bg_selected, palette.accent_primary, 1.5, 1.0)
                } else if is_lod {
                    let border_alpha = if ctx.is_closed { 0.55 } else { 0.85 };
                    (
                        palette.bg_surface,
                        ctx.status_style.glyph_color.alpha(border_alpha),
                        1.0,
                        1.0,
                    )
                } else {
                    (palette.bg_surface, palette.border_subtle, 1.0, 1.0)
                }
            }
        }
    };

    let key = ctx.node.key.clone();
    let hover_key = key.clone();
    let click_key = key.clone();
    let right_port_key = key.clone();
    let card_id = SharedString::from(format!("graph-node-{}:{}", key.project_id, key.id));
    let right_port_id = SharedString::from(format!("graph-port-out-{}:{}", key.project_id, key.id));
    let left_port_id = SharedString::from(format!("graph-port-in-{}:{}", key.project_id, key.id));

    let bar_color = ctx.project_dot_color.unwrap_or(palette.accent_primary);
    let left_port_color = if ctx.is_hover_target && ctx.target_would_cycle {
        palette.edge_cycle_error
    } else if ctx.is_hover_target {
        palette.live_dot
    } else if ctx.is_connecting_mode && !ctx.is_source {
        palette.accent_primary
    } else {
        palette.border_strong
    };

    let badge_text = if ctx.is_hover_target && ctx.target_would_cycle {
        Some((
            SharedString::new_static("⊘ Would create cycle"),
            palette.edge_cycle_error,
        ))
    } else if ctx.is_hover_target {
        let label = match ctx.connecting_source_id.as_deref() {
            Some(src_id) => format!("Link: {src_id} blocks {}", key.id),
            None => format!("Link blocks {}", key.id),
        };
        Some((SharedString::from(label), palette.live_dot))
    } else {
        None
    };

    let right_port_bg = if ctx.is_source {
        palette.accent_primary
    } else {
        palette.bg_surface
    };
    let right_port_border = if ctx.is_source {
        palette.accent_primary
    } else {
        palette.border_strong.alpha(0.75)
    };
    let right_port_opacity = if ctx.highlight_role == HighlightRole::Dimmed {
        0.0
    } else {
        1.0
    };

    let title_color = if ctx.is_closed {
        palette.text_secondary
    } else {
        palette.text_primary
    };

    let lod_tint = ctx.status_style.glyph_color.alpha(if ctx.is_closed {
        if palette.is_dark { 0.20 } else { 0.12 }
    } else if palette.is_dark {
        0.34
    } else {
        0.22
    });
    let lod_accent_color = if ctx.show_project_bar {
        bar_color
    } else {
        ctx.status_style.glyph_color
    };

    div()
        .id(card_id)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(w))
        .h(px(h))
        .rounded(px(radius))
        .bg(bg)
        .border(px(border_width))
        .border_color(border_color)
        .opacity(opacity)
        .cursor_pointer()
        .when(
            ctx.is_selected || ctx.highlight_role == HighlightRole::Focus,
            |this| this.shadow_sm(),
        )
        .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
            if *hovered {
                this.graph_state.hovered_node = Some(hover_key.clone());
                if this.graph_state.connecting_from.is_some() {
                    this.graph_state.connecting_hover_target = Some(hover_key.clone());
                }
            } else {
                if this.graph_state.hovered_node.as_ref() == Some(&hover_key) {
                    this.graph_state.hovered_node = None;
                }
                if this.graph_state.connecting_hover_target.as_ref() == Some(&hover_key) {
                    this.graph_state.connecting_hover_target = None;
                }
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                move |this, _event: &gpui_kit::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    if let Some(source) = this.graph_state.connecting_from.clone() {
                        handle_link_target_click(this, source, click_key.clone(), cx);
                    } else {
                        this.inspector_visible = true;
                        this.select_bead(Some(click_key.clone()), cx);
                    }
                },
            ),
        )
        // Floating cycle / link confirmation badge above hovered target card.
        .when_some(badge_text, |this, (label, color)| {
            this.child(
                div()
                    .absolute()
                    .top(px(-24.0))
                    .left(px(0.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(color)
                    .text_size(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .whitespace_nowrap()
                    .shadow_sm()
                    .child(label),
            )
        })
        // Clean minimal LOD pill/bar node when zoomed far out (< 0.40).
        .when(is_lod, |this| {
            let inset = border_width.clamp(1.0, 2.0);
            let inner_radius = (radius - inset).max(1.0);
            let cap_w = (w * 0.16).clamp(2.5, 5.0);
            this.child(
                div()
                    .absolute()
                    .inset(px(inset))
                    .rounded(px(inner_radius))
                    .bg(lod_tint)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(px(cap_w))
                            .rounded_l(px(inner_radius))
                            .bg(lod_accent_color.alpha(if ctx.is_closed { 0.6 } else { 0.95 })),
                    ),
            )
        })
        // Full card layout at zoom >= 0.40.
        .when(!is_lod, |this| {
            this.when(ctx.show_project_bar, |this| {
                let inset = border_width.clamp(1.0, 2.0);
                this.child(
                    div()
                        .absolute()
                        .left(px(inset))
                        .top(px(inset))
                        .bottom(px(inset))
                        .w(px((3.0 * zoom).clamp(2.0, 4.0)))
                        .rounded_l(px((radius - inset).max(1.0)))
                        .bg(bar_color),
                )
            })
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px((3.0 * zoom).clamp(1.0, 4.0)))
                    .pl(px(pad_x
                        + if ctx.show_project_bar {
                            3.0 * zoom
                        } else {
                            0.0
                        }))
                    .pr(px(pad_x))
                    .py(px(pad_y))
                    .overflow_hidden()
                    // Header row: status glyph, ID, priority pill.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px((5.0 * zoom).clamp(2.0, 6.0)))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px((11.5 * zoom).clamp(6.5, 13.0)))
                                    .text_color(ctx.status_style.glyph_color)
                                    .child(ctx.status_style.glyph),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(ctx.mono_font.clone())
                                    .text_size(px(id_font))
                                    .text_color(palette.text_muted)
                                    .child(key.id.clone()),
                            )
                            .when(!show_compact, |this| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px((4.0 * zoom).clamp(2.5, 5.0)))
                                        .h(px((15.0 * zoom).clamp(10.0, 17.0)))
                                        .flex()
                                        .items_center()
                                        .rounded(px(3.0))
                                        .bg(ctx.priority_style.bg)
                                        .border_1()
                                        .border_color(ctx.priority_style.border)
                                        .text_size(px((9.0 * zoom).clamp(6.5, 10.5)))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ctx.priority_style.text)
                                        .child(ctx.priority_style.label),
                                )
                            }),
                    )
                    // Title (2-line clamp with ellipsis at normal zoom, single-line truncate when compact, hidden below 0.45).
                    .when(zoom >= 0.45, |this| {
                        this.child(if show_compact {
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .text_size(px(title_font))
                                .text_color(title_color)
                                .child(ctx.title)
                                .into_any_element()
                        } else {
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(2)
                                .text_size(px(title_font))
                                .line_height(px((15.0 * zoom).clamp(9.5, 17.0)))
                                .font_weight(if ctx.is_closed {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(title_color)
                                .child(ctx.title)
                                .into_any_element()
                        })
                    }),
            )
        })
        // Left drop target port (emphasized while linking).
        .when(ctx.is_connecting_mode && !ctx.is_source, |this| {
            this.child(
                div()
                    .id(left_port_id)
                    .absolute()
                    .left(px(-port_offset))
                    .top(px((h - port_size) * 0.5))
                    .w(px(port_size))
                    .h(px(port_size))
                    .rounded_full()
                    .bg(palette.bg_surface)
                    .border(px(2.0))
                    .border_color(left_port_color),
            )
        })
        // Right connector port ("Link blocks →") — hover-only or linking mode, suppressed below LOD threshold.
        .when(show_right_port, |this| {
            this.child(
                div()
                    .id(right_port_id)
                    .absolute()
                    .right(px(-port_offset))
                    .top(px((h - port_size) * 0.5))
                    .w(px(port_size))
                    .h(px(port_size))
                    .rounded_full()
                    .bg(right_port_bg)
                    .border(px(1.5))
                    .border_color(right_port_border)
                    .opacity(right_port_opacity)
                    .cursor_crosshair()
                    .hover(|s| s.opacity(1.0).border_color(palette.accent_primary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(
                            move |this, _event: &gpui_kit::MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if this.graph_state.connecting_from.as_ref()
                                    == Some(&right_port_key)
                                {
                                    this.graph_state.cancel_connecting();
                                } else {
                                    this.graph_state.connecting_from = Some(right_port_key.clone());
                                    this.graph_state.connecting_hover_target = None;
                                }
                                cx.notify();
                            },
                        ),
                    ),
            )
        })
}

fn handle_link_target_click(
    app: &mut BeadboardApp,
    source: BeadKey,
    target: BeadKey,
    cx: &mut Context<BeadboardApp>,
) {
    if source == target {
        app.graph_state.cancel_connecting();
        cx.notify();
        return;
    }

    if would_create_cycle(app.store.index(), &source, &target) {
        app.push_toast(
            ToastLevel::Warning,
            format!(
                "Cannot link {} → {}: would create a dependency cycle",
                source.id, target.id
            ),
            None,
            cx,
        );
        cx.notify();
        return;
    }

    let Some(project_cfg) = app.config.project_by_id(&target.project_id).cloned() else {
        app.graph_state.cancel_connecting();
        app.push_toast(
            ToastLevel::Error,
            format!("Project {} is not configured", target.project_id),
            None,
            cx,
        );
        return;
    };

    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&target.project_id) else {
        app.graph_state.cancel_connecting();
        return;
    };

    app.graph_state.cancel_connecting();
    let target_project = target.project_id.clone();
    let source_id = source.id.clone();
    let target_id = target.id.clone();
    let fut = actor.add_dep(&target_id, &source_id, Some("blocks"));

    cx.spawn(async move |this, cx| {
        let res = fut.await;
        let _ = this.update(cx, |app, cx| {
            match res {
                Ok(()) => {
                    app.refresh_project(target_project, cx);
                    if let Some(selected) = app.selected_bead.clone()
                        && (selected == target || selected == source)
                    {
                        app.fetch_detail(selected, cx);
                    }
                    app.push_toast(
                        ToastLevel::Success,
                        format!("Linked {source_id} blocks {target_id}"),
                        None,
                        cx,
                    );
                }
                Err(err) => {
                    app.push_toast(
                        ToastLevel::Error,
                        format!("Failed to link {source_id} blocks {target_id}: {err}"),
                        None,
                        cx,
                    );
                }
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn render_linking_banner(
    source: &BeadKey,
    palette: &BeadPalette,
    mono_font: &SharedString,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .absolute()
        .top(px(12.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(6.0))
                .rounded_full()
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.accent_primary)
                .shadow_md()
                .text_xs()
                .text_color(palette.text_primary)
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(palette.accent_primary),
                )
                .child("Linking from")
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.accent_primary)
                        .child(source.id.clone()),
                )
                .child("— click target node to add blocks edge (Esc to cancel)")
                .child(
                    div()
                        .id("graph-cancel-link-btn")
                        .ml(px(4.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(palette.border_strong)
                        .text_color(palette.text_secondary)
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.graph_state.cancel_connecting();
                                cx.notify();
                            }),
                        )
                        .child("Cancel"),
                ),
        )
}

fn render_empty_state(
    awaiting_subgraph_selection: bool,
    scope_mode: GraphScopeMode,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let (title, subtitle, show_reset) = if awaiting_subgraph_selection {
        (
            "Select a bead to view its subgraph",
            "Choose an issue in Tree, Board, or Focus view, or switch scope back to All.",
            true,
        )
    } else if scope_mode == GraphScopeMode::OpenOnly {
        (
            "No open beads in current scope",
            "Adjust your filters or switch the graph HUD back to All.",
            true,
        )
    } else {
        (
            "No beads to graph",
            "Connect a repository or loosen active filters to explore dependencies.",
            false,
        )
    };

    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child(subtitle),
        )
        .when(show_reset, |this| {
            this.child(
                div()
                    .id("graph-empty-show-all")
                    .mt(px(6.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border_strong)
                    .text_xs()
                    .text_color(palette.text_primary)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.bg_surface_hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.scope = GraphScopeMode::All;
                            cx.notify();
                        }),
                    )
                    .child("Show All"),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn render_hud(
    bounds_w: f32,
    bounds_h: f32,
    zoom_pct: i32,
    direction: LayoutDirection,
    scope_mode: GraphScopeMode,
    node_count: usize,
    edge_count: usize,
    palette: &BeadPalette,
    mono_font: &SharedString,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let divider = || div().w(px(1.0)).h(px(16.0)).bg(palette.border_subtle);

    div()
        .id("graph-hud")
        .absolute()
        .left(px(12.0))
        .bottom(px(12.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .bg(palette.bg_surface.alpha(0.96))
        .border_1()
        .border_color(palette.border_subtle)
        .shadow_md()
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_this, _, _window, cx| {
                cx.stop_propagation();
            }),
        )
        // Fit to View
        .child(
            hud_button("graph-fit-btn", "Fit to View", false, palette).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let (view_w, view_h) = measure_canvas_size(this, window);
                    this.graph_state
                        .fit_to_view(bounds_w, bounds_h, view_w, view_h);
                    cx.notify();
                }),
            ),
        )
        .child(divider())
        // Zoom controls: - / % / +
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    hud_button("graph-zoom-out", "−", false, palette).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let (ax, ay) = estimate_canvas_center(this, window);
                            this.graph_state.zoom_by(1.0 - ZOOM_STEP, ax, ay);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .id("graph-zoom-reset")
                        .min_w(px(42.0))
                        .px(px(4.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_center()
                        .font_family(mono_font.clone())
                        .text_color(palette.text_secondary)
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .text_color(palette.text_primary)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.graph_state.set_zoom(1.0);
                                this.graph_state.set_pan(INITIAL_PAN_X, INITIAL_PAN_Y);
                                cx.notify();
                            }),
                        )
                        .child(format!("{zoom_pct}%")),
                )
                .child(
                    hud_button("graph-zoom-in", "+", false, palette).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let (ax, ay) = estimate_canvas_center(this, window);
                            this.graph_state.zoom_by(1.0 + ZOOM_STEP, ax, ay);
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(divider())
        // Direction toggle: LR / TB
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    hud_button(
                        "graph-dir-lr",
                        "LR",
                        direction == LayoutDirection::LeftToRight,
                        palette,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.direction = LayoutDirection::LeftToRight;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    hud_button(
                        "graph-dir-tb",
                        "TB",
                        direction == LayoutDirection::TopToBottom,
                        palette,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.direction = LayoutDirection::TopToBottom;
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(divider())
        // Scope filter pills: All | Open Only | Subgraph
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    hud_button(
                        "graph-scope-all",
                        "All",
                        scope_mode == GraphScopeMode::All,
                        palette,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.scope = GraphScopeMode::All;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    hud_button(
                        "graph-scope-open",
                        "Open Only",
                        scope_mode == GraphScopeMode::OpenOnly,
                        palette,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.scope = GraphScopeMode::OpenOnly;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    hud_button(
                        "graph-scope-sub",
                        "Subgraph",
                        scope_mode == GraphScopeMode::SelectedSubgraph,
                        palette,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.graph_state.scope = GraphScopeMode::SelectedSubgraph;
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(divider())
        .child(
            div()
                .font_family(mono_font.clone())
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .whitespace_nowrap()
                .child(format!("{node_count}n · {edge_count}e")),
        )
}

fn hud_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: &BeadPalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .bg(if active {
            palette.bg_selected
        } else {
            Hsla::transparent_black()
        })
        .border_1()
        .border_color(if active {
            palette.accent_primary.alpha(0.5)
        } else {
            Hsla::transparent_black()
        })
        .text_color(if active {
            palette.accent_primary
        } else {
            palette.text_secondary
        })
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .hover(|s| {
            s.bg(palette.bg_surface_hover)
                .text_color(palette.text_primary)
        })
        .child(label)
}

fn measure_canvas_size(app: &BeadboardApp, window: &Window) -> (f32, f32) {
    if let Some((w, h)) = app.graph_state.last_canvas_bounds.get()
        && w > 0.0
        && h > 0.0
    {
        return (w, h);
    }
    let vp = window.viewport_size();
    let sidebar_w = if app.sidebar_collapsed {
        SIDEBAR_RAIL_EST
    } else {
        SIDEBAR_EXPANDED_EST
    };
    let inspector_w = if app.inspector_visible {
        INSPECTOR_EST
    } else {
        0.0
    };
    let view_w = (vp.width.as_f32() - sidebar_w - inspector_w).max(240.0);
    let view_h = (vp.height.as_f32() - CHROME_TOP_HEIGHT).max(200.0);
    (view_w, view_h)
}

fn estimate_canvas_center(app: &BeadboardApp, window: &Window) -> (f32, f32) {
    let (view_w, view_h) = measure_canvas_size(app, window);
    (view_w * 0.5, view_h * 0.5)
}

fn canvas_local_point(app: &BeadboardApp, win_x: f32, win_y: f32) -> (f32, f32) {
    if let Some((ox, oy)) = app.graph_state.last_canvas_origin.get() {
        return ((win_x - ox).max(0.0), (win_y - oy).max(0.0));
    }
    let sidebar_est = if app.sidebar_collapsed {
        SIDEBAR_RAIL_EST
    } else {
        SIDEBAR_EXPANDED_EST
    };
    (
        (win_x - sidebar_est).max(0.0),
        (win_y - CHROME_TOP_HEIGHT).max(0.0),
    )
}

fn classify_edge_style(
    edge: &LayoutEdge,
    focus: Option<&BeadKey>,
    upstream: &HashSet<BeadKey>,
    downstream: &HashSet<BeadKey>,
) -> EdgePaintStyle {
    let Some(focus) = focus else {
        return EdgePaintStyle::Normal;
    };

    if edge.kind == GraphEdgeKind::Blocks {
        let on_upstream = (edge.to == *focus && upstream.contains(&edge.from))
            || (upstream.contains(&edge.from) && upstream.contains(&edge.to));
        if on_upstream {
            return EdgePaintStyle::Upstream;
        }
        let on_downstream = (edge.from == *focus && downstream.contains(&edge.to))
            || (downstream.contains(&edge.from) && downstream.contains(&edge.to));
        if on_downstream {
            return EdgePaintStyle::Downstream;
        }
    } else if edge.from == *focus || edge.to == *focus {
        return EdgePaintStyle::Incident;
    }

    EdgePaintStyle::Dimmed
}

fn chain_highlight_colors(palette: &BeadPalette) -> (Hsla, Hsla) {
    if palette.is_dark {
        (
            Hsla::from(gpui_kit::rgb(0xFB7185)), // rose/amber upstream
            Hsla::from(gpui_kit::rgb(0x2DD4BF)), // teal downstream
        )
    } else {
        (
            Hsla::from(gpui_kit::rgb(0xE11D48)), // rose/amber upstream
            Hsla::from(gpui_kit::rgb(0x0F766E)), // teal downstream
        )
    }
}

fn paint_dot_grid(
    bounds: Bounds<gpui_kit::Pixels>,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    palette: &BeadPalette,
    window: &mut Window,
) {
    let mut step = GRID_STEP * zoom;
    while step < 18.0 {
        step *= 2.0;
    }
    let w = bounds.size.width.as_f32();
    let h = bounds.size.height.as_f32();
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let cols = (w / step).ceil() as usize + 1;
    let rows = (h / step).ceil() as usize + 1;
    if cols.saturating_mul(rows) > MAX_GRID_DOTS {
        return;
    }

    let ox = bounds.origin.x.as_f32();
    let oy = bounds.origin.y.as_f32();
    let start_x = pan_x.rem_euclid(step);
    let start_y = pan_y.rem_euclid(step);
    let dot_size = if palette.is_dark { 1.5 } else { 1.75 };
    let dot_color = palette
        .border_strong
        .alpha(if palette.is_dark { 0.35 } else { 0.45 });

    let mut y = start_y;
    while y < h {
        let mut x = start_x;
        while x < w {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + x), px(oy + y)),
                    size(px(dot_size), px(dot_size)),
                ),
                dot_color,
            ));
            x += step;
        }
        y += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_layout_edge(
    bounds: Bounds<gpui_kit::Pixels>,
    edge: &CanvasEdgeSpec,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    direction: LayoutDirection,
    palette: &BeadPalette,
    window: &mut Window,
) {
    let (upstream_accent, downstream_accent) = chain_highlight_colors(palette);
    let base_color = match edge.kind {
        GraphEdgeKind::Blocks => palette.edge_blocks,
        GraphEdgeKind::ParentChild => palette.edge_parent_child,
        GraphEdgeKind::Related => palette.edge_related,
    };

    let (color, stroke_w) = match edge.style {
        EdgePaintStyle::Normal => (base_color, 1.5 * zoom),
        EdgePaintStyle::Upstream => (upstream_accent, 2.4 * zoom),
        EdgePaintStyle::Downstream => (downstream_accent, 2.4 * zoom),
        EdgePaintStyle::Incident => (base_color.alpha(0.9), 2.0 * zoom),
        EdgePaintStyle::Dimmed => (base_color.alpha(0.20), 1.2 * zoom),
    };

    let ox = bounds.origin.x.as_f32() + pan_x;
    let oy = bounds.origin.y.as_f32() + pan_y;
    let (start, ctrl1, ctrl2, end) = compute_cubic_bezier(edge, ox, oy, zoom, direction);

    let mut builder = PathBuilder::stroke(px(stroke_w.clamp(1.0, 3.2)));
    if edge.is_cross_project {
        builder = builder.dash_array(&[
            px((5.0 * zoom).clamp(3.0, 8.0)),
            px((4.0 * zoom).clamp(2.5, 7.0)),
        ]);
    }
    builder.move_to(start);
    builder.cubic_bezier_to(end, ctrl1, ctrl2);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }

    if edge.kind != GraphEdgeKind::Related {
        paint_arrowhead(ctrl2, end, (7.0 * zoom).clamp(3.5, 10.0), color, window);
    }
}

fn paint_preview_edge(
    bounds: Bounds<gpui_kit::Pixels>,
    preview: &PreviewEdgeSpec,
    pan_x: f32,
    pan_y: f32,
    zoom: f32,
    palette: &BeadPalette,
    window: &mut Window,
) {
    let color = if preview.would_cycle {
        palette.edge_cycle_error
    } else {
        palette.live_dot
    };
    let ox = bounds.origin.x.as_f32() + pan_x;
    let oy = bounds.origin.y.as_f32() + pan_y;

    let start = point(
        px(ox + (preview.from_x + preview.from_w) * zoom),
        px(oy + (preview.from_y + preview.from_h * 0.5) * zoom),
    );
    let end = point(
        px(ox + preview.to_x * zoom),
        px(oy + (preview.to_y + preview.to_h * 0.5) * zoom),
    );
    let dx = ((end.x.as_f32() - start.x.as_f32()).abs() * 0.5).max(40.0 * zoom);
    let ctrl1 = point(px(start.x.as_f32() + dx), start.y);
    let ctrl2 = point(px(end.x.as_f32() - dx), end.y);

    let mut builder = PathBuilder::stroke(px((2.2 * zoom).clamp(1.6, 3.4)));
    if preview.would_cycle {
        builder = builder.dash_array(&[px(6.0), px(4.0)]);
    }
    builder.move_to(start);
    builder.cubic_bezier_to(end, ctrl1, ctrl2);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
    paint_arrowhead(ctrl2, end, (7.5 * zoom).clamp(5.0, 10.0), color, window);
}

fn compute_cubic_bezier(
    edge: &CanvasEdgeSpec,
    ox: f32,
    oy: f32,
    zoom: f32,
    direction: LayoutDirection,
) -> (
    Point<gpui_kit::Pixels>,
    Point<gpui_kit::Pixels>,
    Point<gpui_kit::Pixels>,
    Point<gpui_kit::Pixels>,
) {
    match direction {
        LayoutDirection::LeftToRight => {
            let sx = ox + (edge.from_x + edge.from_w) * zoom;
            let sy = oy + (edge.from_y + edge.from_h * 0.5) * zoom;
            let tx = ox + edge.to_x * zoom;
            let ty = oy + (edge.to_y + edge.to_h * 0.5) * zoom;

            if sx <= tx + 2.0 {
                let dx = ((tx - sx).abs() * 0.5).max(38.0 * zoom);
                (
                    point(px(sx), px(sy)),
                    point(px(sx + dx), px(sy)),
                    point(px(tx - dx), px(ty)),
                    point(px(tx), px(ty)),
                )
            } else {
                // Feedback arc from cycle breaking loops cleanly beneath the nodes.
                let drop_y = (oy + edge.from_y.max(edge.to_y) * zoom)
                    + (edge.from_h.max(edge.to_h) + 34.0) * zoom;
                (
                    point(px(sx), px(sy)),
                    point(px(sx + 48.0 * zoom), px(drop_y)),
                    point(px(tx - 48.0 * zoom), px(drop_y)),
                    point(px(tx), px(ty)),
                )
            }
        }
        LayoutDirection::TopToBottom => {
            let sx = ox + (edge.from_x + edge.from_w * 0.5) * zoom;
            let sy = oy + (edge.from_y + edge.from_h) * zoom;
            let tx = ox + (edge.to_x + edge.to_w * 0.5) * zoom;
            let ty = oy + edge.to_y * zoom;

            if sy <= ty + 2.0 {
                let dy = ((ty - sy).abs() * 0.5).max(34.0 * zoom);
                (
                    point(px(sx), px(sy)),
                    point(px(sx), px(sy + dy)),
                    point(px(tx), px(ty - dy)),
                    point(px(tx), px(ty)),
                )
            } else {
                // Feedback arc loops cleanly to the right of the nodes.
                let swing_x = (ox + edge.from_x.max(edge.to_x) * zoom)
                    + (edge.from_w.max(edge.to_w) + 40.0) * zoom;
                (
                    point(px(sx), px(sy)),
                    point(px(swing_x), px(sy + 44.0 * zoom)),
                    point(px(swing_x), px(ty - 44.0 * zoom)),
                    point(px(tx), px(ty)),
                )
            }
        }
    }
}

fn paint_arrowhead(
    ctrl: Point<gpui_kit::Pixels>,
    tip: Point<gpui_kit::Pixels>,
    arrow_len: f32,
    color: Hsla,
    window: &mut Window,
) {
    let dx = tip.x.as_f32() - ctrl.x.as_f32();
    let dy = tip.y.as_f32() - ctrl.y.as_f32();
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.001 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let half_w = arrow_len * 0.48;
    let base_x = tip.x.as_f32() - ux * arrow_len;
    let base_y = tip.y.as_f32() - uy * arrow_len;
    let left = point(px(base_x - uy * half_w), px(base_y + ux * half_w));
    let right = point(px(base_x + uy * half_w), px(base_y - ux * half_w));

    let mut arrow = PathBuilder::fill();
    arrow.move_to(tip);
    arrow.line_to(left);
    arrow.line_to(right);
    arrow.close();
    if let Ok(path) = arrow.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(project: &str, id: &str) -> BeadKey {
        BeadKey::new(project, id)
    }

    #[test]
    fn effective_zoom_defaults_to_one_and_clamps() {
        let mut state = GraphViewState::default();
        assert_eq!(state.effective_zoom(), 1.0);
        assert_eq!(state.effective_pan(), (INITIAL_PAN_X, INITIAL_PAN_Y));

        state.set_zoom(0.01);
        assert_eq!(state.effective_zoom(), MIN_ZOOM);
        assert_eq!(MIN_ZOOM, 0.08);

        state.set_zoom(5.0);
        assert_eq!(state.effective_zoom(), MAX_ZOOM);

        state.zoom = f32::NAN;
        assert_eq!(state.effective_zoom(), 1.0);
    }

    #[test]
    fn fit_to_view_frames_45_node_19_layer_graph_with_positive_margins() {
        let mut state = GraphViewState::default();
        // 19 layers * 216px + 18 gaps * 84px + 80px outer pad = 5696px wide; ~500px tall.
        let bounds_w = 19.0 * 216.0 + 18.0 * 84.0 + 80.0;
        let bounds_h = 4.0 * 74.0 + 3.0 * 24.0 + 80.0;
        let view_w = 840.0;
        let view_h = 780.0;

        state.fit_to_view(bounds_w, bounds_h, view_w, view_h);
        let z = state.effective_zoom();
        assert!(z > MIN_ZOOM, "expected zoom {z} > MIN_ZOOM {MIN_ZOOM}");
        assert!(z < LOD_ZOOM_THRESHOLD, "expected low-zoom LOD mode at {z}");

        let left_margin = state.pan_x;
        let right_margin = view_w - (state.pan_x + bounds_w * z);
        let top_margin = state.pan_y;
        let bottom_margin = view_h - (state.pan_y + bounds_h * z);

        assert!(left_margin >= 30.0, "left margin too small: {left_margin}");
        assert!(
            right_margin >= 30.0,
            "right margin too small: {right_margin}"
        );
        assert!(top_margin >= 30.0, "top margin too small: {top_margin}");
        assert!(
            bottom_margin >= 30.0,
            "bottom margin too small: {bottom_margin}"
        );
    }

    #[test]
    fn zoom_by_preserves_anchor_world_coordinate() {
        let mut state = GraphViewState::default();
        state.set_pan(100.0, 60.0);
        state.set_zoom(1.0);

        let anchor_x = 300.0;
        let anchor_y = 200.0;
        let before_world_x = (anchor_x - state.pan_x) / state.effective_zoom();
        let before_world_y = (anchor_y - state.pan_y) / state.effective_zoom();

        state.zoom_by(1.5, anchor_x, anchor_y);

        let after_world_x = (anchor_x - state.pan_x) / state.effective_zoom();
        let after_world_y = (anchor_y - state.pan_y) / state.effective_zoom();
        assert!((before_world_x - after_world_x).abs() < 0.01);
        assert!((before_world_y - after_world_y).abs() < 0.01);
    }

    #[test]
    fn fit_to_view_centers_and_clamps_zoom() {
        let mut state = GraphViewState::default();
        state.fit_to_view(1200.0, 600.0, 800.0, 600.0);
        let z = state.effective_zoom();
        assert!((MIN_ZOOM..=MAX_ZOOM).contains(&z));
        assert!((state.pan_x - (800.0 - 1200.0 * z) * 0.5).abs() < 0.01);
        assert!((state.pan_y - (600.0 - 600.0 * z) * 0.5).abs() < 0.01);

        // Huge graph clamps at MIN_ZOOM.
        state.fit_to_view(20_000.0, 10_000.0, 800.0, 600.0);
        assert_eq!(state.effective_zoom(), MIN_ZOOM);
    }

    #[test]
    fn edge_style_classification_highlights_upstream_and_downstream() {
        let focus = k("p", "F");
        let upstream = HashSet::from([k("p", "U1"), k("p", "U2")]);
        let downstream = HashSet::from([k("p", "D1")]);

        let e_up = LayoutEdge {
            from: k("p", "U1"),
            to: focus.clone(),
            kind: GraphEdgeKind::Blocks,
            is_cross_project: false,
        };
        let e_down = LayoutEdge {
            from: focus.clone(),
            to: k("p", "D1"),
            kind: GraphEdgeKind::Blocks,
            is_cross_project: false,
        };
        let e_unrelated = LayoutEdge {
            from: k("p", "X"),
            to: k("p", "Y"),
            kind: GraphEdgeKind::Blocks,
            is_cross_project: false,
        };
        let e_parent = LayoutEdge {
            from: k("p", "E"),
            to: focus.clone(),
            kind: GraphEdgeKind::ParentChild,
            is_cross_project: false,
        };

        assert_eq!(
            classify_edge_style(&e_up, Some(&focus), &upstream, &downstream),
            EdgePaintStyle::Upstream
        );
        assert_eq!(
            classify_edge_style(&e_down, Some(&focus), &upstream, &downstream),
            EdgePaintStyle::Downstream
        );
        assert_eq!(
            classify_edge_style(&e_unrelated, Some(&focus), &upstream, &downstream),
            EdgePaintStyle::Dimmed
        );
        assert_eq!(
            classify_edge_style(&e_parent, Some(&focus), &upstream, &downstream),
            EdgePaintStyle::Incident
        );
        assert_eq!(
            classify_edge_style(&e_unrelated, None, &upstream, &downstream),
            EdgePaintStyle::Normal
        );
    }
}
