//! 3-pane `BeadboardApp` shell, 2-row consolidated chrome, live runtime wiring, and focus manager.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::beads::actor::{RepoActorPool, RetryPolicy};
use crate::beads::types::{BdError, BeadDetail, BeadKey, MemoryKey, RememberInput, StatusCategory};
use crate::beads::watcher::{EventsWatcher, RepoHealth, WatcherConfig, WatcherEvent};
use crate::config::{
    AppConfig, BdPreflight, DEFAULT_SCAN_MAX_DEPTH, ProjectConfig, ThemeMode, check_bd_preflight,
    check_bd_preflight_async, discover_beads_repos_async, infer_repo_prefix,
};
use crate::store::knowledge::{filter_and_group_memories, filter_kv_entries};
use crate::store::{
    OriginFilter, ProjectScope, QueryFilter, SortOrder, StatusFilter, UnifiedStore,
};
use crate::ui::detail::{render_detail_inspector, step_find_cursor};
use crate::ui::modals::{
    CommandPaletteState, CreateDraft, CreateEditModalState, CreateEditMode, PaletteAction,
    PaletteItem, PaletteItemKind, build_palette_items, render_command_palette,
    render_create_edit_modal, render_shortcut_help_modal,
};
use crate::ui::onboarding::{
    DiscoveryModalState, render_discovery_modal, render_welcome_canvas, render_workspace_banners,
};
use crate::ui::sidebar::render_sidebar;
use crate::ui::state::{
    ActivePane, ActiveView, EscapeOutcome, InspectorHistory, KeyCommand, ToastLevel, ToastMessage,
    classify_key_command, handle_escape,
};
use crate::ui::theme::{BeadPalette, apply_theme_mode};
use crate::ui::views::board_view::BoardViewState;
use crate::ui::views::epics_insights_view::EpicsInsightsState;
use crate::ui::views::focus_view::FocusViewState;
use crate::ui::views::graph_view::GraphViewState;
use crate::ui::views::knowledge_view::{
    self, KnowledgeTab, KnowledgeViewState, MemoryEditorMode, MemoryEditorState,
    PendingEditorAction, adjacent_memory_key, can_save_memory, memory_list_child_index,
    move_selection_index, resolve_remember_target_project, visible_memory_rows,
};
use crate::ui::views::render_active_view;
use crate::ui::views::tree_view::{
    TreeCollapseAction, TreeExpandAction, tree_collapse_or_parent, tree_expand_or_child,
    tree_move_next, tree_move_prev,
};

const SIDEBAR_EXPANDED_WIDTH: f32 = 220.0;
const SIDEBAR_MIN_WIDTH: f32 = 180.0;
const SIDEBAR_MAX_WIDTH: f32 = 320.0;
const SIDEBAR_RAIL_WIDTH: f32 = 44.0;
const INSPECTOR_DEFAULT_WIDTH: f32 = 380.0;
const INSPECTOR_MIN_WIDTH: f32 = 280.0;
const INSPECTOR_MAX_WIDTH: f32 = 600.0;
pub(crate) const CHROME_ROW_1_HEIGHT: f32 = 44.0;
pub(crate) const CHROME_ROW_2_HEIGHT: f32 = 38.0;
const MAX_TOASTS: usize = 4;

/// Which Row 2 filter dropdown popover is currently open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterPopoverKind {
    Status,
    Priority,
    Type,
    Label,
}

/// Root GPUI view hosting Beadboard's 3-pane workspace shell and live multi-repo runtime.
pub struct BeadboardApp {
    pub config: AppConfig,
    pub store: UnifiedStore,
    pub actors: RepoActorPool,
    pub watchers: HashMap<String, EventsWatcher>,
    pub watcher_tx: smol::channel::Sender<WatcherEvent>,
    pub bd_preflight: BdPreflight,
    pub active_view: ActiveView,
    pub active_pane: ActivePane,
    pub project_scope: ProjectScope,
    pub sidebar_collapsed: bool,
    pub inspector_visible: bool,
    pub filter: QueryFilter,
    pub sort: SortOrder,
    pub expanded_nodes: HashSet<BeadKey>,
    pub selected_bead: Option<BeadKey>,
    pub multi_selected: HashSet<BeadKey>,
    pub inspector_history: InspectorHistory,
    pub toasts: Vec<ToastMessage>,
    pub text_input_focused: bool,
    pub open_filter_popover: Option<FilterPopoverKind>,
    pub detail_cache: HashMap<BeadKey, BeadDetail>,
    pub detail_loading: HashSet<BeadKey>,
    pub memories_loading: HashSet<String>,
    pub comment_input: Entity<TextareaState>,
    pub comment_submitting: bool,
    pub detail_find_open: bool,
    pub detail_find_input: Entity<InputState>,
    pub detail_find_query: String,
    pub detail_find_cursor: usize,
    pub dep_link_open: bool,
    pub dep_link_input: Entity<InputState>,
    pub discovery_modal: Option<DiscoveryModalState>,
    pub create_edit_modal: Option<CreateEditModalState>,
    pub saved_create_draft: Option<CreateDraft>,
    pub command_palette: Option<CommandPaletteState>,
    pub shortcut_help_open: bool,
    pub search_input: Entity<InputState>,
    pub knowledge_search_input: Entity<InputState>,
    pub dismissed_polling_banners: HashSet<String>,
    pub board_state: BoardViewState,
    pub focus_state: FocusViewState,
    pub graph_state: GraphViewState,
    pub epics_state: EpicsInsightsState,
    pub knowledge_state: KnowledgeViewState,
    pub focus_handle: FocusHandle,

    next_toast_id: u64,
    detail_request_seq: u64,
    detail_in_flight_seq: HashMap<BeadKey, u64>,
    loading_projects: HashSet<String>,
    has_open_popover: bool,
    _watcher_pump_task: Option<Task<()>>,
    _search_subscriptions: Vec<Subscription>,
}

impl BeadboardApp {
    /// Construct the root app view, wire live repo actors/watchers, and kick off initial loads.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = AppConfig::load().unwrap_or_else(|err| {
            tracing::warn!(error = %err, "Failed to load config; falling back to defaults");
            AppConfig::default()
        });

        let bd_preflight = check_bd_preflight(config.bd_path.as_deref());
        let bd_bin = match &bd_preflight {
            BdPreflight::Ready { path, .. } | BdPreflight::TooOld { path, .. } => path.clone(),
            BdPreflight::NotFound { .. } => config
                .bd_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("bd")),
        };

        let actors = RepoActorPool::with_config(
            bd_bin.clone(),
            config.human_actor.clone(),
            RetryPolicy::default(),
        );
        let (watcher_tx, watcher_rx) = smol::channel::unbounded();

        let active_view = ActiveView::from(config.default_view);
        let focus_handle = cx.focus_handle();
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search issues… (/)"));
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, state, event, window, cx| match event {
                InputEvent::Change => {
                    this.filter.search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.text_input_focused = true;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.focus_handle.focus(window, cx);
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
            },
        );

        let comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Add a comment… (⌘Enter to post)")
                .soft_wrap(true)
                .auto_grow(3, 8)
        });
        let comment_sub =
            cx.subscribe_in(
                &comment_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Focus => {
                        this.text_input_focused = true;
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        this.sync_text_input_focused(window, cx);
                        cx.notify();
                    }
                    InputEvent::Change => {
                        cx.notify();
                    }
                    InputEvent::PressEnter { secondary, .. } => {
                        if *secondary {
                            this.submit_comment(window, cx);
                        }
                    }
                },
            );

        let detail_find_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find in details…"));
        let detail_find_sub = cx.subscribe_in(
            &detail_find_input,
            window,
            |this, state, event, window, cx| match event {
                InputEvent::Change => {
                    this.detail_find_query = state.read(cx).value().to_string();
                    this.detail_find_cursor = 0;
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.text_input_focused = true;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(ref key) = this.selected_bead
                        && let Some(bead) = this.store.get_bead(key)
                    {
                        let comments = this
                            .detail_cache
                            .get(key)
                            .map(|d| d.comments.as_slice())
                            .unwrap_or(&[]);
                        let total = crate::ui::detail::count_detail_find_matches(
                            bead,
                            comments,
                            &this.detail_find_query,
                        );
                        this.detail_find_cursor =
                            step_find_cursor(this.detail_find_cursor, total, true);
                        cx.notify();
                    }
                }
            },
        );

        let dep_link_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Bead ID (e.g. beadboard-iwo.1)"));
        let dep_link_sub = cx.subscribe_in(
            &dep_link_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Focus => {
                    this.text_input_focused = true;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
                InputEvent::Change => {
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_dep_link(window, cx);
                }
            },
        );

        let knowledge_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search keys & values… (/)"));
        let knowledge_search_sub = cx.subscribe_in(
            &knowledge_search_input,
            window,
            |this, state, event, window, cx| match event {
                InputEvent::Change => {
                    this.knowledge_state.search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.text_input_focused = true;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.focus_handle.focus(window, cx);
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }
            },
        );

        let mut app = Self {
            config,
            store: UnifiedStore::new(),
            actors,
            watchers: HashMap::new(),
            watcher_tx,
            bd_preflight,
            active_view,
            active_pane: ActivePane::MainView,
            project_scope: ProjectScope::AllProjects,
            sidebar_collapsed: false,
            inspector_visible: true,
            filter: QueryFilter::default(),
            sort: SortOrder::default(),
            expanded_nodes: HashSet::new(),
            selected_bead: None,
            multi_selected: HashSet::new(),
            inspector_history: InspectorHistory::new(),
            toasts: Vec::new(),
            text_input_focused: false,
            open_filter_popover: None,
            detail_cache: HashMap::new(),
            detail_loading: HashSet::new(),
            memories_loading: HashSet::new(),
            comment_input,
            comment_submitting: false,
            detail_find_open: false,
            detail_find_input,
            detail_find_query: String::new(),
            detail_find_cursor: 0,
            dep_link_open: false,
            dep_link_input,
            discovery_modal: None,
            create_edit_modal: None,
            saved_create_draft: None,
            command_palette: None,
            shortcut_help_open: false,
            search_input,
            knowledge_search_input,
            dismissed_polling_banners: HashSet::new(),
            board_state: BoardViewState::default(),
            focus_state: FocusViewState::default(),
            graph_state: GraphViewState::default(),
            epics_state: EpicsInsightsState::default(),
            knowledge_state: KnowledgeViewState::default(),
            focus_handle,
            next_toast_id: 1,
            detail_request_seq: 0,
            detail_in_flight_seq: HashMap::new(),
            loading_projects: HashSet::new(),
            has_open_popover: false,
            _watcher_pump_task: None,
            _search_subscriptions: vec![
                search_sub,
                comment_sub,
                detail_find_sub,
                dep_link_sub,
                knowledge_search_sub,
            ],
        };

        match &app.bd_preflight {
            BdPreflight::Ready { path, version } => {
                tracing::info!(path = %path.display(), %version, "Detected bd CLI");
            }
            BdPreflight::TooOld {
                path,
                version,
                min_required,
            } => {
                let (maj, min, pat) = *min_required;
                app.push_toast(
                    ToastLevel::Warning,
                    format!(
                        "bd {version} at {} is older than required {maj}.{min}.{pat}",
                        path.display()
                    ),
                    None,
                    cx,
                );
            }
            BdPreflight::NotFound { .. } => {
                app.push_toast(
                    ToastLevel::Warning,
                    "Could not find `bd` CLI — install bd v1.4.0+ or configure its path",
                    None,
                    cx,
                );
            }
        }

        // Start actors and watchers for every enabled repository.
        let enabled_projects: Vec<ProjectConfig> = app
            .config
            .projects
            .iter()
            .filter(|p| p.enabled)
            .cloned()
            .collect();

        for project in &enabled_projects {
            app.start_project_runtime(project, &bd_bin);
        }

        // Pump live WatcherEvents into UnifiedStore and trigger re-renders.
        let pump_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = watcher_rx.recv().await {
                let should_continue = this
                    .update(cx, |app, cx| {
                        app.handle_watcher_event(event, cx);
                    })
                    .is_ok();
                if !should_continue {
                    break;
                }
            }
        });
        app._watcher_pump_task = Some(pump_task);

        // Kick off initial parallel snapshot loads across all enabled repos.
        if !enabled_projects.is_empty() {
            app.refresh_all(cx);
        }

        // Ensure root keyboard focus starts on the app shell so shortcuts work immediately.
        app.focus_handle.focus(window, cx);

        app
    }

    /// Return the currently resolved `bd` executable path.
    pub fn bd_bin_path(&self) -> PathBuf {
        match &self.bd_preflight {
            BdPreflight::Ready { path, .. } | BdPreflight::TooOld { path, .. } => path.clone(),
            BdPreflight::NotFound { .. } => self
                .config
                .bd_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("bd")),
        }
    }

    /// Returns `true` when `project_id` has an in-flight snapshot reload.
    pub fn is_project_loading(&self, project_id: &str) -> bool {
        self.loading_projects.contains(project_id)
    }

    /// Returns `true` when `project_id` has an in-flight knowledge/memories sync.
    pub fn is_project_memories_loading(&self, project_id: &str) -> bool {
        self.memories_loading.contains(project_id)
    }

    /// Return the active single-project configuration, if scoped to one repository.
    pub fn active_project_config(&self) -> Option<&ProjectConfig> {
        match &self.project_scope {
            ProjectScope::AllProjects => None,
            ProjectScope::SingleProject(id) => self.config.project_by_id(id),
        }
    }

    /// Switch between `AllProjects` and a specific repository scope.
    pub fn select_project_scope(&mut self, scope: ProjectScope, cx: &mut Context<Self>) {
        if self.project_scope == scope {
            return;
        }
        self.project_scope = scope.clone();
        self.filter.project_scope = scope;
        self.multi_selected.clear();
        self.knowledge_state.pending_forget = None;
        if self.active_view == ActiveView::Knowledge {
            self.refresh_stale_memories_for_scope(15, cx);
        }
        cx.notify();
    }

    /// Select (or clear) the active bead, record it in `inspector_history`, and fetch details.
    pub fn select_bead(&mut self, key: Option<BeadKey>, cx: &mut Context<Self>) {
        if let Some(ref k) = key {
            self.inspector_history.push(k.clone());
        }
        let changed = self.selected_bead != key;
        self.selected_bead = key.clone();
        if changed {
            self.detail_find_cursor = 0;
        }
        if let Some(k) = key {
            self.fetch_detail(k, cx);
        }
        cx.notify();
    }

    /// Navigate backward in the inspector history trail (`⌘[`).
    pub fn inspector_back(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.inspector_history.back().cloned() {
            self.selected_bead = Some(prev.clone());
            self.inspector_visible = true;
            self.detail_find_cursor = 0;
            self.fetch_detail(prev, cx);
            cx.notify();
        }
    }

    /// Navigate forward in the inspector history trail (`⌘]`).
    pub fn inspector_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.inspector_history.forward().cloned() {
            self.selected_bead = Some(next.clone());
            self.inspector_visible = true;
            self.detail_find_cursor = 0;
            self.fetch_detail(next, cx);
            cx.notify();
        }
    }

    /// Asynchronously fetch `actor.show_detail(&key.id)` into `detail_cache` with a monotonic
    /// request sequence race guard so stale responses never overwrite newer loads.
    pub fn fetch_detail(&mut self, key: BeadKey, cx: &mut Context<Self>) {
        let Some(project_cfg) = self.config.project_by_id(&key.project_id).cloned() else {
            return;
        };
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&key.project_id) else {
            return;
        };

        self.detail_request_seq = self.detail_request_seq.wrapping_add(1);
        let seq = self.detail_request_seq;
        self.detail_in_flight_seq.insert(key.clone(), seq);
        self.detail_loading.insert(key.clone());

        let fut = actor.show_detail(&key.id);
        cx.spawn(async move |this, cx| {
            let res = fut.await;
            let _ = this.update(cx, |app, cx| {
                let is_latest = app.detail_in_flight_seq.get(&key).copied() == Some(seq);
                if !is_latest {
                    return;
                }
                app.detail_loading.remove(&key);
                match res {
                    Ok(detail) => {
                        app.detail_cache.insert(key, detail);
                    }
                    Err(err) => {
                        tracing::debug!(bead = %key, error = %err, "Failed to fetch bead detail");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Submit the comment currently entered in `comment_input` (`⌘Enter`).
    pub fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.comment_submitting {
            return;
        }
        let Some(key) = self.selected_bead.clone() else {
            return;
        };
        let body = self.comment_input.read(cx).value().trim().to_owned();
        if body.is_empty() {
            return;
        }
        let Some(project_cfg) = self.config.project_by_id(&key.project_id).cloned() else {
            self.push_toast(
                ToastLevel::Error,
                format!("Project {} is not configured", key.project_id),
                None,
                cx,
            );
            return;
        };
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&key.project_id) else {
            return;
        };

        self.comment_submitting = true;
        cx.notify();

        let fut = actor.add_comment(&key.id, &body);
        let weak_this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let res = fut.await;
                let _ = cx.update(|window, cx| {
                    let _ = weak_this.update(cx, |app, cx| {
                        app.comment_submitting = false;
                        match res {
                            Ok(()) => {
                                app.comment_input
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                app.fetch_detail(key.clone(), cx);
                                app.refresh_project(key.project_id.clone(), cx);
                                app.push_toast(
                                    ToastLevel::Success,
                                    format!("Added comment to {}", key.id),
                                    None,
                                    cx,
                                );
                            }
                            Err(err) => {
                                app.push_toast(
                                    ToastLevel::Error,
                                    format!("Failed to add comment to {}: {err}", key.id),
                                    None,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    /// Open and focus the compact Find-in-Details bar (`⌘F`).
    pub fn open_detail_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inspector_visible = true;
        self.detail_find_open = true;
        self.active_pane = ActivePane::DetailInspector;
        self.detail_find_input
            .update(cx, |state, cx| state.focus(window, cx));
        self.text_input_focused = true;
        cx.notify();
    }

    /// Close the Find-in-Details bar and restore focus to the app shell.
    pub fn close_detail_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.detail_find_open = false;
        self.detail_find_query.clear();
        self.detail_find_cursor = 0;
        self.detail_find_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.focus_handle.focus(window, cx);
        self.sync_text_input_focused(window, cx);
        cx.notify();
    }

    /// Toggle the inline `+ Link` blocking dependency input in the Detail Inspector.
    pub fn toggle_dep_link_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dep_link_open {
            self.dep_link_open = false;
            self.dep_link_input
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.focus_handle.focus(window, cx);
            self.sync_text_input_focused(window, cx);
        } else {
            self.dep_link_open = true;
            self.active_pane = ActivePane::DetailInspector;
            self.dep_link_input
                .update(cx, |state, cx| state.focus(window, cx));
            self.text_input_focused = true;
        }
        cx.notify();
    }

    /// Link a blocking dependency from the inline `+ Link` input in the Detail Inspector.
    pub fn submit_dep_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.selected_bead.clone() else {
            return;
        };
        let target_id = self.dep_link_input.read(cx).value().trim().to_owned();
        if target_id.is_empty() {
            return;
        }
        let Some(project_cfg) = self.config.project_by_id(&key.project_id).cloned() else {
            self.push_toast(
                ToastLevel::Error,
                format!("Project {} is not configured", key.project_id),
                None,
                cx,
            );
            return;
        };
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&key.project_id) else {
            return;
        };

        let fut = actor.add_dep(&key.id, &target_id, Some("blocks"));
        let weak_this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let res = fut.await;
                let _ = cx.update(|window, cx| {
                    let _ = weak_this.update(cx, |app, cx| {
                        match res {
                            Ok(()) => {
                                app.dep_link_open = false;
                                app.dep_link_input
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                app.focus_handle.focus(window, cx);
                                app.sync_text_input_focused(window, cx);
                                app.refresh_project(key.project_id.clone(), cx);
                                app.fetch_detail(key.clone(), cx);
                                app.push_toast(
                                    ToastLevel::Success,
                                    format!("Linked {} ← {target_id} (blocks)", key.id),
                                    None,
                                    cx,
                                );
                            }
                            Err(err) => {
                                app.push_toast(
                                    ToastLevel::Error,
                                    format!("Failed to link {} ← {target_id}: {err}", key.id),
                                    None,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
    }

    /// Toggle the left sidebar between `220px` expanded and `44px` monogram rail (`⌘B`).
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        cx.notify();
    }

    /// Toggle the right Detail Inspector pane (`⌘\`).
    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_visible = !self.inspector_visible;
        if !self.inspector_visible && self.active_pane == ActivePane::DetailInspector {
            self.active_pane = ActivePane::MainView;
        }
        cx.notify();
    }

    /// Switch the active center workspace view (`1`–`6`).
    pub fn set_view(&mut self, view: ActiveView, cx: &mut Context<Self>) {
        if self.active_view == view {
            return;
        }
        self.active_view = view;
        self.knowledge_state.pending_forget = None;
        if view == ActiveView::Knowledge {
            self.open_filter_popover = None;
            self.refresh_stale_memories_for_scope(15, cx);
        }
        cx.notify();
    }

    /// Update which workspace pane holds keyboard focus.
    pub fn set_active_pane(&mut self, pane: ActivePane, cx: &mut Context<Self>) {
        if self.active_pane == pane {
            return;
        }
        self.active_pane = pane;
        cx.notify();
    }

    /// Record whether a text input or composer currently owns focus.
    pub fn set_text_input_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.text_input_focused == focused {
            return;
        }
        self.text_input_focused = focused;
        cx.notify();
    }

    /// Recompute `text_input_focused` from all active `Input` / `Textarea` entities and modal state.
    pub fn sync_text_input_focused(&mut self, window: &Window, cx: &App) -> bool {
        let search_focused = self.search_input.focus_handle(cx).is_focused(window);
        let knowledge_search_focused = self
            .knowledge_search_input
            .focus_handle(cx)
            .is_focused(window);
        let comment_focused = self.comment_input.focus_handle(cx).is_focused(window);
        let find_focused =
            self.detail_find_open && self.detail_find_input.focus_handle(cx).is_focused(window);
        let dep_link_focused =
            self.dep_link_open && self.dep_link_input.focus_handle(cx).is_focused(window);
        let knowledge_editor_focused = self.knowledge_state.has_focused_input(window, cx);
        let modal_input_focused = self
            .create_edit_modal
            .as_ref()
            .is_some_and(|m| m.has_focused_input(window, cx))
            || self
                .command_palette
                .as_ref()
                .is_some_and(|p| p.has_focused_input(window, cx));
        let focused = search_focused
            || knowledge_search_focused
            || comment_focused
            || find_focused
            || dep_link_focused
            || knowledge_editor_focused
            || modal_input_focused
            || self.active_pane == ActivePane::Modal;
        self.text_input_focused = focused;
        focused
    }

    /// Resolve the default target project ID for creating a new issue.
    ///
    /// Priority: selected bead's project → active single project → first enabled project.
    pub fn default_create_project_id(&self) -> Option<String> {
        if let Some(ref key) = self.selected_bead
            && self
                .config
                .project_by_id(&key.project_id)
                .is_some_and(|p| p.enabled)
        {
            return Some(key.project_id.clone());
        }
        if let ProjectScope::SingleProject(ref id) = self.project_scope
            && self.config.project_by_id(id).is_some_and(|p| p.enabled)
        {
            return Some(id.clone());
        }
        self.config
            .projects
            .iter()
            .find(|p| p.enabled)
            .map(|p| p.id.clone())
    }

    /// Open the Create Issue modal, optionally resuming `saved_create_draft`.
    pub fn open_create_modal(
        &mut self,
        resume_draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(default_project_id) = self.default_create_project_id() else {
            self.push_toast(
                ToastLevel::Warning,
                "Add a project before creating an issue",
                None,
                cx,
            );
            return;
        };

        self.command_palette = None;
        self.discovery_modal = None;
        self.shortcut_help_open = false;

        let draft = if resume_draft {
            let mut saved = self
                .saved_create_draft
                .clone()
                .unwrap_or_else(|| CreateDraft::new(default_project_id.clone()));
            if saved.target_project_id.trim().is_empty()
                || self
                    .config
                    .project_by_id(&saved.target_project_id)
                    .is_none_or(|p| !p.enabled)
            {
                saved.target_project_id = default_project_id;
            }
            saved
        } else {
            CreateDraft::new(default_project_id)
        };

        let modal = CreateEditModalState::new(CreateEditMode::Create, draft, None, window, cx);
        self.create_edit_modal = Some(modal);
        self.active_pane = ActivePane::Modal;
        self.text_input_focused = true;
        cx.notify();
    }

    /// Open the Edit Issue modal pre-populated with `key`'s current bead fields.
    pub fn open_edit_modal(&mut self, key: BeadKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bead) = self.store.get_bead(&key).cloned() else {
            self.push_toast(
                ToastLevel::Error,
                format!("Could not find {} to edit", key.id),
                None,
                cx,
            );
            return;
        };

        self.command_palette = None;
        self.discovery_modal = None;
        self.shortcut_help_open = false;

        let draft = CreateDraft::from_bead(key.project_id.clone(), &bead);
        let modal =
            CreateEditModalState::new(CreateEditMode::Edit(key), draft, Some(bead), window, cx);
        self.create_edit_modal = Some(modal);
        self.active_pane = ActivePane::Modal;
        self.text_input_focused = true;
        cx.notify();
    }

    /// Close the Create/Edit modal.
    ///
    /// In Create mode when `discard` is `false` and the form is dirty, the draft is preserved
    /// in `self.saved_create_draft` so the user can resume it from the top bar.
    pub fn close_create_edit_modal(
        &mut self,
        discard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.create_edit_modal.take() else {
            return;
        };

        if matches!(modal.mode, CreateEditMode::Create) {
            if discard {
                self.saved_create_draft = None;
            } else {
                let snapshot = modal.snapshot_draft(cx);
                if snapshot.is_dirty() {
                    self.saved_create_draft = Some(snapshot);
                    self.push_toast(
                        ToastLevel::Info,
                        "Draft saved — click \"Resume draft\" to continue",
                        None,
                        cx,
                    );
                }
            }
        }

        if self.active_pane == ActivePane::Modal {
            self.active_pane = ActivePane::MainView;
        }
        self.focus_handle.focus(window, cx);
        self.sync_text_input_focused(window, cx);
        cx.notify();
    }

    /// Submit the active Create/Edit modal via its target repository's `RepoActor`.
    pub fn submit_create_edit_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (mode, draft, original_bead, target_project_id) = {
            let Some(ref mut modal) = self.create_edit_modal else {
                return;
            };
            if modal.submitting {
                return;
            }
            let snapshot = modal.snapshot_draft(cx);
            if snapshot.title.trim().is_empty() {
                modal.error = Some("Title is required.".to_owned());
                cx.notify();
                return;
            }
            if snapshot.target_project_id.trim().is_empty() {
                modal.error = Some("Select a target project.".to_owned());
                cx.notify();
                return;
            }
            modal.error = None;
            modal.submitting = true;
            let project_id = snapshot.target_project_id.clone();
            (
                modal.mode.clone(),
                snapshot,
                modal.original_bead.clone(),
                project_id,
            )
        };

        let Some(project_cfg) = self.config.project_by_id(&target_project_id).cloned() else {
            if let Some(ref mut modal) = self.create_edit_modal {
                modal.submitting = false;
                modal.error = Some("Target project is no longer configured.".to_owned());
            }
            cx.notify();
            return;
        };

        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&target_project_id) else {
            if let Some(ref mut modal) = self.create_edit_modal {
                modal.submitting = false;
                modal.error = Some("Failed to initialize repository actor.".to_owned());
            }
            cx.notify();
            return;
        };

        cx.notify();

        match mode {
            CreateEditMode::Create => {
                let input = draft.to_create_input();
                let create_fut = actor.create(input);
                let project_name = project_cfg.name.clone();
                let weak_this = cx.entity().downgrade();
                window
                    .spawn(cx, async move |cx| {
                        let res = create_fut.await;
                        let _ = cx.update(|window, cx| {
                            let _ = weak_this.update(cx, |app, cx| match res {
                                Ok(created_id) => {
                                    app.create_edit_modal = None;
                                    app.saved_create_draft = None;
                                    if app.active_pane == ActivePane::Modal {
                                        app.active_pane = ActivePane::MainView;
                                    }
                                    app.focus_handle.focus(window, cx);
                                    app.sync_text_input_focused(window, cx);
                                    app.refresh_project(target_project_id.clone(), cx);
                                    let new_key =
                                        BeadKey::new(target_project_id, created_id.clone());
                                    app.select_bead(Some(new_key), cx);
                                    app.inspector_visible = true;
                                    app.push_toast(
                                        ToastLevel::Success,
                                        format!("Created {created_id} in {project_name}"),
                                        None,
                                        cx,
                                    );
                                }
                                Err(err) => {
                                    let msg = err.to_string();
                                    if let Some(ref mut modal) = app.create_edit_modal {
                                        modal.submitting = false;
                                        modal.error = Some(msg.clone());
                                    }
                                    app.push_toast(
                                        ToastLevel::Error,
                                        format!("Failed to create issue: {msg}"),
                                        None,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .detach();
            }
            CreateEditMode::Edit(key) => {
                let Some(original) = original_bead else {
                    if let Some(ref mut modal) = self.create_edit_modal {
                        modal.submitting = false;
                        modal.error = Some("Missing original issue snapshot.".to_owned());
                    }
                    cx.notify();
                    return;
                };
                let update_input = draft.to_update_input(&original);
                let added_deps = draft.added_deps(&original);

                if update_input.is_empty() && added_deps.is_empty() {
                    self.create_edit_modal = None;
                    if self.active_pane == ActivePane::Modal {
                        self.active_pane = ActivePane::MainView;
                    }
                    self.focus_handle.focus(window, cx);
                    self.sync_text_input_focused(window, cx);
                    cx.notify();
                    return;
                }

                let update_fut =
                    (!update_input.is_empty()).then(|| actor.update(&key.id, update_input));
                let dep_futs: Vec<_> = added_deps
                    .into_iter()
                    .map(|(dep_type, target)| actor.add_dep(&key.id, &target, dep_type.as_deref()))
                    .collect();

                let issue_id = key.id.clone();
                let weak_this = cx.entity().downgrade();
                window
                    .spawn(cx, async move |cx| {
                        let mut error: Option<String> = None;
                        if let Some(fut) = update_fut
                            && let Err(err) = fut.await
                        {
                            error = Some(err.to_string());
                        }
                        if error.is_none() {
                            for fut in dep_futs {
                                if let Err(err) = fut.await {
                                    error = Some(err.to_string());
                                    break;
                                }
                            }
                        }

                        let _ = cx.update(|window, cx| {
                            let _ = weak_this.update(cx, |app, cx| match error {
                                None => {
                                    app.create_edit_modal = None;
                                    if app.active_pane == ActivePane::Modal {
                                        app.active_pane = ActivePane::MainView;
                                    }
                                    app.focus_handle.focus(window, cx);
                                    app.sync_text_input_focused(window, cx);
                                    app.refresh_project(target_project_id, cx);
                                    app.push_toast(
                                        ToastLevel::Success,
                                        format!("Updated {issue_id}"),
                                        None,
                                        cx,
                                    );
                                }
                                Some(msg) => {
                                    if let Some(ref mut modal) = app.create_edit_modal {
                                        modal.submitting = false;
                                        modal.error = Some(msg.clone());
                                    }
                                    app.push_toast(
                                        ToastLevel::Error,
                                        format!("Failed to update {issue_id}: {msg}"),
                                        None,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .detach();
            }
        }
    }

    /// Open (or toggle closed) the `⌘K` Command Palette.
    pub fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.is_some() {
            self.close_command_palette(window, cx);
            return;
        }
        self.discovery_modal = None;
        self.shortcut_help_open = false;
        self.open_filter_popover = None;
        let items = build_palette_items(
            &self.config,
            &self.store,
            self.filter.hide_closed,
            self.config.theme_mode,
        );
        let palette_state = CommandPaletteState::new(items, window, cx);
        self.command_palette = Some(palette_state);
        self.active_pane = ActivePane::Modal;
        self.text_input_focused = true;
        cx.notify();
    }

    /// Close the `⌘K` Command Palette without executing a command.
    pub fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.take().is_some() {
            if self.active_pane == ActivePane::Modal && self.create_edit_modal.is_none() {
                self.active_pane = ActivePane::MainView;
            }
            if self.create_edit_modal.is_none() {
                self.focus_handle.focus(window, cx);
            }
            self.sync_text_input_focused(window, cx);
            cx.notify();
        }
    }

    /// Toggle the `?` Keyboard Shortcut Cheat Sheet modal.
    pub fn toggle_shortcut_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcut_help_open {
            self.close_shortcut_help(window, cx);
        } else {
            self.open_filter_popover = None;
            self.command_palette = None;
            self.discovery_modal = None;
            self.create_edit_modal = None;
            self.shortcut_help_open = true;
            self.active_pane = ActivePane::Modal;
            self.focus_handle.focus(window, cx);
            self.sync_text_input_focused(window, cx);
            cx.notify();
        }
    }

    /// Close the `?` Keyboard Shortcut Cheat Sheet modal and restore focus to the app shell.
    pub fn close_shortcut_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcut_help_open {
            self.shortcut_help_open = false;
            if self.active_pane == ActivePane::Modal
                && self.create_edit_modal.is_none()
                && self.command_palette.is_none()
                && self.discovery_modal.is_none()
            {
                self.active_pane = ActivePane::MainView;
            }
            self.focus_handle.focus(window, cx);
            self.sync_text_input_focused(window, cx);
            cx.notify();
        }
    }

    /// Execute the selected [`PaletteItem`] and close the Command Palette.
    pub fn execute_palette_item(
        &mut self,
        item: &PaletteItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = item.kind.clone();
        self.command_palette = None;
        if self.active_pane == ActivePane::Modal {
            self.active_pane = ActivePane::MainView;
        }
        let opens_modal = matches!(kind, PaletteItemKind::Action(PaletteAction::CreateIssue));
        let focuses_knowledge_editor =
            matches!(kind, PaletteItemKind::Action(PaletteAction::RememberMemory));
        if !opens_modal && !focuses_knowledge_editor {
            self.focus_handle.focus(window, cx);
        }
        self.sync_text_input_focused(window, cx);

        match kind {
            PaletteItemKind::Action(action) => match action {
                PaletteAction::CreateIssue => self.open_create_modal(false, window, cx),
                PaletteAction::RememberMemory => {
                    self.active_view = ActiveView::Knowledge;
                    self.open_filter_popover = None;
                    self.knowledge_state.active_tab = KnowledgeTab::Memories;
                    self.refresh_stale_memories_for_scope(15, cx);
                    self.open_memory_create(None, window, cx);
                }
                PaletteAction::CycleTheme => self.cycle_theme_mode(window, cx),
                PaletteAction::ToggleSidebar => self.toggle_sidebar(cx),
                PaletteAction::ToggleInspector => self.toggle_inspector(cx),
                PaletteAction::RefreshAll => self.refresh_all(cx),
                PaletteAction::ToggleHideClosed => {
                    self.filter.hide_closed = !self.filter.hide_closed;
                    cx.notify();
                }
            },
            PaletteItemKind::View(view) => {
                self.set_view(view, cx);
            }
            PaletteItemKind::Project(scope) => {
                self.select_project_scope(scope, cx);
            }
            PaletteItemKind::Issue(key) => {
                self.select_bead(Some(key), cx);
                self.inspector_visible = true;
                cx.notify();
            }
            PaletteItemKind::Memory(mem_key) => {
                self.open_memory_from_palette(mem_key, window, cx);
            }
        }
    }

    /// Clear the live search query and keep `search_input` in sync.
    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.search_query.clear();
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// Clear the Knowledge view search query and keep `knowledge_search_input` in sync.
    pub fn clear_knowledge_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.knowledge_state.search_query.clear();
        self.knowledge_search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// Navigate to a specific memory from the `⌘K` Command Palette, expanding scope and clearing
    /// conflicting search filters when needed.
    pub fn open_memory_from_palette(
        &mut self,
        mem_key: MemoryKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_view = ActiveView::Knowledge;
        self.open_filter_popover = None;
        self.knowledge_state.active_tab = KnowledgeTab::Memories;
        self.knowledge_state.pending_forget = None;

        if let ProjectScope::SingleProject(ref scoped_id) = self.project_scope
            && scoped_id != &mem_key.project_id
        {
            self.project_scope = ProjectScope::AllProjects;
            self.filter.project_scope = ProjectScope::AllProjects;
        }

        self.knowledge_state
            .collapsed_groups
            .remove(&mem_key.project_id);

        if !self.knowledge_state.search_query.trim().is_empty() {
            let still_visible = filter_and_group_memories(
                &self.store,
                &self.project_scope,
                &self.knowledge_state.search_query,
            )
            .iter()
            .any(|g| g.items.iter().any(|r| r.key == mem_key));
            if !still_visible {
                self.clear_knowledge_search(window, cx);
            }
        }

        self.select_memory_row(mem_key.clone(), window, cx);
        self.scroll_memory_into_view(&mem_key);
        self.refresh_stale_memories_for_scope(15, cx);
    }

    /// Open the inline Memory editor in `Create` mode inside View 6's right pane.
    pub fn open_memory_create(
        &mut self,
        preferred_project_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_project_id) = resolve_remember_target_project(
            preferred_project_id.as_deref(),
            self.knowledge_state.selected_memory.as_ref(),
            &self.project_scope,
            &self.config,
        ) else {
            self.push_toast(
                ToastLevel::Warning,
                "Add a project before remembering a memory",
                None,
                cx,
            );
            return;
        };

        if self
            .knowledge_state
            .editor
            .as_ref()
            .is_some_and(|ed| ed.is_dirty(cx))
        {
            if let Some(ref mut ed) = self.knowledge_state.editor {
                ed.dirty_confirm_open = true;
                ed.pending_action_after_discard =
                    Some(PendingEditorAction::Create(Some(target_project_id)));
            }
            cx.notify();
            return;
        }

        self.active_view = ActiveView::Knowledge;
        self.open_filter_popover = None;
        self.knowledge_state.active_tab = KnowledgeTab::Memories;
        self.knowledge_state.pending_forget = None;

        self.open_memory_editor_with_mode(
            MemoryEditorMode::Create { target_project_id },
            window,
            cx,
        );
    }

    /// Open the inline Memory editor in `Edit` mode pre-populated with `key`'s value.
    pub fn open_memory_edit(
        &mut self,
        key: MemoryKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.store.get_memory(&key).cloned() else {
            self.push_toast(
                ToastLevel::Error,
                format!("Could not find memory `{}` to edit", key.key),
                None,
                cx,
            );
            return;
        };

        if self
            .knowledge_state
            .editor
            .as_ref()
            .is_some_and(|ed| ed.is_dirty(cx))
        {
            if let Some(ref mut ed) = self.knowledge_state.editor {
                ed.dirty_confirm_open = true;
                ed.pending_action_after_discard = Some(PendingEditorAction::Edit(key));
            }
            cx.notify();
            return;
        }

        self.knowledge_state.active_tab = KnowledgeTab::Memories;
        self.knowledge_state.selected_memory = Some(key.clone());
        self.knowledge_state.pending_forget = None;

        self.open_memory_editor_with_mode(
            MemoryEditorMode::Edit {
                key,
                original_value: entry.value,
            },
            window,
            cx,
        );
    }

    fn open_memory_editor_with_mode(
        &mut self,
        mode: MemoryEditorMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial_content = match &mode {
            MemoryEditorMode::Create { .. } => String::new(),
            MemoryEditorMode::Edit { original_value, .. } => original_value.clone(),
        };

        let key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Auto-slug from content if omitted (e.g. dolt-locking)")
        });
        let content_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Write a durable architecture decision, command, or invariant… (Markdown supported)")
                .default_value(initial_content)
                .soft_wrap(true)
        });

        let key_sub = cx.subscribe_in(
            &key_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    if let Some(ref mut ed) = this.knowledge_state.editor {
                        ed.budget_exceeded_error = None;
                        ed.error = None;
                        ed.dirty_confirm_open = false;
                        ed.pending_action_after_discard = None;
                    }
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.text_input_focused = true;
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                }
                InputEvent::PressEnter { secondary, .. } => {
                    if *secondary {
                        this.submit_memory_editor(false, window, cx);
                    }
                }
            },
        );

        let content_sub =
            cx.subscribe_in(
                &content_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(ref mut ed) = this.knowledge_state.editor {
                            ed.budget_exceeded_error = None;
                            ed.error = None;
                            ed.dirty_confirm_open = false;
                            ed.pending_action_after_discard = None;
                        }
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.text_input_focused = true;
                    }
                    InputEvent::Blur => {
                        this.sync_text_input_focused(window, cx);
                    }
                    InputEvent::PressEnter { secondary, .. } => {
                        if *secondary {
                            this.submit_memory_editor(false, window, cx);
                        }
                    }
                },
            );

        content_input.update(cx, |state, cx| state.focus(window, cx));

        self.knowledge_state.editor = Some(MemoryEditorState {
            mode,
            key_input,
            content_input,
            submitting: false,
            budget_exceeded_error: None,
            error: None,
            dirty_confirm_open: false,
            pending_action_after_discard: None,
            _subscriptions: vec![key_sub, content_sub],
        });
        self.active_pane = ActivePane::MainView;
        self.text_input_focused = true;
        cx.notify();
    }

    /// Select a memory row in View 6, guarding unsaved changes if the inline editor is dirty.
    pub fn select_memory_row(
        &mut self,
        key: MemoryKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.knowledge_state.pending_forget = None;
        if let Some(editor) = self.knowledge_state.editor.as_ref() {
            if matches!(&editor.mode, MemoryEditorMode::Edit { key: k, .. } if k == &key) {
                return;
            }
            if editor.is_dirty(cx) {
                if let Some(ref mut ed) = self.knowledge_state.editor {
                    ed.dirty_confirm_open = true;
                    ed.pending_action_after_discard = Some(PendingEditorAction::Select(key));
                }
                cx.notify();
                return;
            }
            self.knowledge_state.editor = None;
        }
        self.knowledge_state.selected_memory = Some(key);
        self.active_pane = ActivePane::MainView;
        self.focus_handle.focus(window, cx);
        self.sync_text_input_focused(window, cx);
        cx.notify();
    }

    /// Attempt to close the inline Memory editor, prompting inline if there are unsaved changes.
    pub fn request_close_memory_editor(
        &mut self,
        pending_select: Option<MemoryKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_dirty = self
            .knowledge_state
            .editor
            .as_ref()
            .is_some_and(|ed| ed.is_dirty(cx));
        if is_dirty {
            if let Some(ref mut ed) = self.knowledge_state.editor {
                ed.dirty_confirm_open = true;
                ed.pending_action_after_discard = pending_select.map(PendingEditorAction::Select);
            }
            cx.notify();
            return;
        }
        self.knowledge_state.editor = None;
        if let Some(key) = pending_select {
            self.knowledge_state.selected_memory = Some(key);
        }
        self.focus_handle.focus(window, cx);
        self.sync_text_input_focused(window, cx);
        cx.notify();
    }

    /// Force-discard unsaved changes in the inline Memory editor and apply any queued action.
    pub fn discard_memory_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending_action = self
            .knowledge_state
            .editor
            .take()
            .and_then(|ed| ed.pending_action_after_discard);
        match pending_action {
            Some(PendingEditorAction::Select(key)) => {
                self.knowledge_state.selected_memory = Some(key);
                self.focus_handle.focus(window, cx);
                self.sync_text_input_focused(window, cx);
                cx.notify();
            }
            Some(PendingEditorAction::Create(preferred_project_id)) => {
                self.open_memory_create(preferred_project_id, window, cx);
            }
            Some(PendingEditorAction::Edit(key)) => {
                self.open_memory_edit(key, window, cx);
            }
            None => {
                self.focus_handle.focus(window, cx);
                self.sync_text_input_focused(window, cx);
                cx.notify();
            }
        }
    }

    /// Submit the active inline Memory editor via `actor.remember`, handling warnings and
    /// `--force` budget recovery without losing editor text.
    pub fn submit_memory_editor(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (target_project_id, explicit_key, content) = {
            let Some(ref mut ed) = self.knowledge_state.editor else {
                return;
            };
            let key_value = ed.key_input.read(cx).value().to_string();
            let content_value = ed.content_input.read(cx).value().to_string();
            if !can_save_memory(&ed.mode, &key_value, &content_value, ed.submitting) {
                return;
            }
            let target_project_id = ed.mode.target_project_id().to_owned();
            let explicit_key = match &ed.mode {
                MemoryEditorMode::Edit { key, .. } => Some(key.key.clone()),
                MemoryEditorMode::Create { .. } => {
                    let trimmed = key_value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                }
            };
            ed.submitting = true;
            ed.error = None;
            if force {
                ed.budget_exceeded_error = None;
            }
            (target_project_id, explicit_key, content_value)
        };

        let Some(project_cfg) = self.config.project_by_id(&target_project_id).cloned() else {
            if let Some(ref mut ed) = self.knowledge_state.editor {
                ed.submitting = false;
                ed.error = Some("Target project is no longer configured.".to_owned());
            }
            cx.notify();
            return;
        };

        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&target_project_id) else {
            if let Some(ref mut ed) = self.knowledge_state.editor {
                ed.submitting = false;
                ed.error = Some("Failed to initialize repository actor.".to_owned());
            }
            cx.notify();
            return;
        };

        cx.notify();

        let input = RememberInput {
            key: explicit_key,
            content,
            force,
        };
        let fut = actor.remember(input);
        let weak_this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let res = fut.await;
                let _ = cx.update(|window, cx| {
                    let _ = weak_this.update(cx, |app, cx| match res {
                        Ok(result) => {
                            let saved_key = result.entry.key.clone();
                            app.store.upsert_memory(&target_project_id, result.entry);
                            app.knowledge_state
                                .collapsed_groups
                                .remove(&target_project_id);
                            let mem_key =
                                MemoryKey::new(target_project_id.clone(), saved_key.clone());
                            app.knowledge_state.selected_memory = Some(mem_key.clone());
                            app.knowledge_state.editor = None;
                            app.knowledge_state.pending_forget = None;
                            app.focus_handle.focus(window, cx);
                            app.sync_text_input_focused(window, cx);
                            app.refresh_project_memories(target_project_id, cx);
                            app.scroll_memory_into_view(&mem_key);
                            if let Some(warning) = result.warning {
                                app.push_toast(
                                    ToastLevel::Warning,
                                    format!("Saved {saved_key}: {warning}"),
                                    None,
                                    cx,
                                );
                            } else {
                                app.push_toast(
                                    ToastLevel::Success,
                                    format!("Saved memory {saved_key}"),
                                    None,
                                    cx,
                                );
                            }
                            cx.notify();
                        }
                        Err(BdError::MemoryBudgetExceeded { message, hint }) => {
                            if let Some(ref mut ed) = app.knowledge_state.editor {
                                ed.submitting = false;
                                ed.budget_exceeded_error = Some((message, hint));
                            }
                            cx.notify();
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            if let Some(ref mut ed) = app.knowledge_state.editor {
                                ed.submitting = false;
                                ed.error = Some(msg.clone());
                            }
                            app.push_toast(
                                ToastLevel::Error,
                                format!("Failed to save memory: {msg}"),
                                None,
                                cx,
                            );
                            cx.notify();
                        }
                    });
                });
            })
            .detach();
    }

    /// Execute the confirmed inline Forget action, selecting an adjacent memory and offering an
    /// Undo toast to restore it.
    pub fn confirm_forget_memory(
        &mut self,
        key: MemoryKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project_cfg) = self.config.project_by_id(&key.project_id).cloned() else {
            self.knowledge_state.pending_forget = None;
            self.push_toast(
                ToastLevel::Error,
                format!("Project {} is not configured", key.project_id),
                None,
                cx,
            );
            return;
        };
        let Some(saved_value) = self.store.get_memory(&key).map(|m| m.value.clone()) else {
            self.knowledge_state.pending_forget = None;
            cx.notify();
            return;
        };

        let query = self.knowledge_state.search_query.trim().to_owned();
        let groups = filter_and_group_memories(&self.store, &self.project_scope, &query);
        let flat_rows: Vec<_> = groups
            .iter()
            .flat_map(|g| g.items.iter().cloned())
            .collect();
        let next_selection = adjacent_memory_key(&flat_rows, &key);

        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&key.project_id) else {
            self.knowledge_state.pending_forget = None;
            return;
        };

        self.knowledge_state.pending_forget = None;
        let fut = actor.forget(&key.key);
        let weak_this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let res = fut.await;
                let _ = cx.update(|window, cx| {
                    let _ = weak_this.update(cx, |app, cx| match res {
                        Ok(deleted) => {
                            app.store.remove_memory(&key.project_id, &key.key);
                            app.knowledge_state.selected_memory = next_selection;
                            app.focus_handle.focus(window, cx);
                            app.sync_text_input_focused(window, cx);
                            app.refresh_project_memories(key.project_id.clone(), cx);
                            if deleted {
                                app.knowledge_state.last_forgotten =
                                    Some((key.project_id.clone(), key.key.clone(), saved_value));
                                app.push_undo_forget_toast(
                                    format!("Forgot memory {}", key.key),
                                    cx,
                                );
                            } else {
                                app.push_toast(
                                    ToastLevel::Info,
                                    format!("Memory {} was already removed", key.key),
                                    None,
                                    cx,
                                );
                            }
                            cx.notify();
                        }
                        Err(err) => {
                            app.focus_handle.focus(window, cx);
                            app.sync_text_input_focused(window, cx);
                            app.push_toast(
                                ToastLevel::Error,
                                format!("Failed to forget {}: {err}", key.key),
                                None,
                                cx,
                            );
                            cx.notify();
                        }
                    });
                });
            })
            .detach();
    }

    /// Restore the last forgotten memory via `actor.remember` with `force: true`.
    pub fn undo_last_forget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project_id, key, value)) = self.knowledge_state.last_forgotten.take() else {
            return;
        };
        let Some(project_cfg) = self.config.project_by_id(&project_id).cloned() else {
            self.push_toast(
                ToastLevel::Error,
                format!("Project {project_id} is not configured"),
                None,
                cx,
            );
            return;
        };
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&project_id) else {
            return;
        };

        let fut = actor.remember(RememberInput {
            key: Some(key.clone()),
            content: value.clone(),
            force: true,
        });
        let weak_this = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let res = fut.await;
                let _ = cx.update(|window, cx| {
                    let _ = weak_this.update(cx, |app, cx| match res {
                        Ok(result) => {
                            let restored_key = result.entry.key.clone();
                            app.store.upsert_memory(&project_id, result.entry);
                            let mem_key = MemoryKey::new(project_id.clone(), restored_key.clone());
                            app.knowledge_state.selected_memory = Some(mem_key.clone());
                            app.knowledge_state.active_tab = KnowledgeTab::Memories;
                            app.knowledge_state.collapsed_groups.remove(&project_id);
                            app.focus_handle.focus(window, cx);
                            app.sync_text_input_focused(window, cx);
                            app.refresh_project_memories(project_id, cx);
                            app.scroll_memory_into_view(&mem_key);
                            app.push_toast(
                                ToastLevel::Success,
                                format!("Restored memory {restored_key}"),
                                None,
                                cx,
                            );
                            cx.notify();
                        }
                        Err(err) => {
                            app.knowledge_state.last_forgotten =
                                Some((project_id, key.clone(), value));
                            app.push_toast(
                                ToastLevel::Error,
                                format!("Failed to restore {key}: {err}"),
                                None,
                                cx,
                            );
                            cx.notify();
                        }
                    });
                });
            })
            .detach();
    }

    fn scroll_memory_into_view(&self, target: &MemoryKey) {
        let query = self.knowledge_state.search_query.trim();
        let groups = filter_and_group_memories(&self.store, &self.project_scope, query);
        let enabled_repo_count = self.config.projects.iter().filter(|p| p.enabled).count();
        let use_grouped = matches!(self.project_scope, ProjectScope::AllProjects)
            && enabled_repo_count >= 2
            && self.knowledge_state.is_grouped();
        if let Some(child_idx) = memory_list_child_index(
            &groups,
            &self.knowledge_state.collapsed_groups,
            use_grouped,
            target,
        ) {
            self.knowledge_state
                .list_scroll_handle
                .scroll_to_item(child_idx);
        }
    }

    fn knowledge_move_selection(&mut self, next: bool, cx: &mut Context<Self>) -> bool {
        let query = self.knowledge_state.search_query.trim().to_owned();
        match self.knowledge_state.active_tab {
            KnowledgeTab::Memories => {
                let groups = filter_and_group_memories(&self.store, &self.project_scope, &query);
                let enabled_repo_count = self.config.projects.iter().filter(|p| p.enabled).count();
                let use_grouped = matches!(self.project_scope, ProjectScope::AllProjects)
                    && enabled_repo_count >= 2
                    && self.knowledge_state.is_grouped();
                let visible = visible_memory_rows(
                    &groups,
                    &self.knowledge_state.collapsed_groups,
                    use_grouped,
                );
                let current_idx = self
                    .knowledge_state
                    .selected_memory
                    .as_ref()
                    .and_then(|sel| visible.iter().position(|r| &r.key == sel))
                    .or(if visible.is_empty() { None } else { Some(0) });
                if let Some(next_idx) = move_selection_index(visible.len(), current_idx, next) {
                    let target = visible[next_idx].key.clone();
                    self.knowledge_state.selected_memory = Some(target.clone());
                    self.knowledge_state.pending_forget = None;
                    if let Some(child_idx) = memory_list_child_index(
                        &groups,
                        &self.knowledge_state.collapsed_groups,
                        use_grouped,
                        &target,
                    ) {
                        self.knowledge_state
                            .list_scroll_handle
                            .scroll_to_item(child_idx);
                    }
                    cx.notify();
                    return true;
                }
            }
            KnowledgeTab::KvStore => {
                let kv_rows = filter_kv_entries(&self.store, &self.project_scope, &query);
                let current_idx = self
                    .knowledge_state
                    .selected_kv
                    .as_ref()
                    .and_then(|(pid, k)| {
                        kv_rows
                            .iter()
                            .position(|r| &r.project_id == pid && &r.entry.key == k)
                    })
                    .or(if kv_rows.is_empty() { None } else { Some(0) });
                if let Some(next_idx) = move_selection_index(kv_rows.len(), current_idx, next) {
                    let row = &kv_rows[next_idx];
                    self.knowledge_state.selected_kv =
                        Some((row.project_id.clone(), row.entry.key.clone()));
                    self.knowledge_state
                        .list_scroll_handle
                        .scroll_to_item(next_idx);
                    cx.notify();
                    return true;
                }
            }
        }
        false
    }

    /// Cycle appearance preference (`System` → `Light` → `Dark` → `System`), apply, and persist.
    pub fn cycle_theme_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.config.theme_mode {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        };
        self.config.theme_mode = next;
        apply_theme_mode(next, Some(window), cx);
        if let Err(err) = self.config.save() {
            tracing::warn!(error = %err, "Failed to persist theme mode");
        }
        cx.notify();
    }

    /// Reload snapshots (`list_all`, `statuses`, `types`) in parallel across all enabled repos.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let project_ids: Vec<String> = self
            .config
            .projects
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.id.clone())
            .collect();

        for id in project_ids {
            self.refresh_project(id, cx);
        }
    }

    /// Reload a single repository snapshot via its serialized `RepoActor`.
    pub fn refresh_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        let Some(project_cfg) = self.config.project_by_id(&project_id).cloned() else {
            return;
        };
        let bd_bin = self.bd_bin_path();
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        if !self.watchers.contains_key(&project_cfg.id) {
            self.start_watcher(&project_cfg, &bd_bin);
        }

        let Some(actor) = self.actors.get(&project_id) else {
            return;
        };

        self.loading_projects.insert(project_id.clone());
        self.memories_loading.insert(project_id.clone());
        self.store
            .set_project_health(&project_id, RepoHealth::Syncing);
        cx.notify();

        let list_fut = actor.list_all(false);
        let statuses_fut = actor.statuses();
        let types_fut = actor.types();
        let knowledge_fut = actor.list_knowledge();
        let budget_fut = actor.config_get("memories.budget-chars");

        cx.spawn(async move |this, cx| {
            let beads_res = list_fut.await;
            let statuses_res = statuses_fut.await;
            let types_res = types_fut.await;
            let knowledge_res = knowledge_fut.await;
            let budget_res = budget_fut.await;

            let _ = this.update(cx, |app, cx| {
                app.loading_projects.remove(&project_id);
                app.memories_loading.remove(&project_id);
                match beads_res {
                    Ok(beads) => {
                        let statuses = statuses_res.unwrap_or_else(|err| {
                            tracing::debug!(project_id, error = %err, "Failed to load statuses");
                            Vec::new()
                        });
                        let types = types_res.unwrap_or_else(|err| {
                            tracing::debug!(project_id, error = %err, "Failed to load types");
                            Vec::new()
                        });
                        app.store.upsert_project_snapshot(
                            project_cfg,
                            beads,
                            statuses,
                            types,
                            Utc::now(),
                        );
                        // Keep health accurate when the watcher is active.
                        let next_health = if app.watchers.contains_key(&project_id) {
                            app.store
                                .project(&project_id)
                                .map(|s| s.health.clone())
                                .filter(|h| !matches!(h, RepoHealth::Syncing))
                                .unwrap_or(RepoHealth::Live)
                        } else {
                            RepoHealth::Polling { reason: None }
                        };
                        app.store.set_project_health(&project_id, next_health);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        tracing::warn!(project_id, error = %msg, "Snapshot reload failed");
                        app.store
                            .set_project_health(&project_id, RepoHealth::Error(msg.clone()));
                        app.push_toast(
                            ToastLevel::Error,
                            format!("Failed to load {}: {msg}", project_cfg.name),
                            Some(project_id.clone()),
                            cx,
                        );
                    }
                }
                app.apply_knowledge_sync_result(&project_id, knowledge_res, budget_res);
                if let Some(selected) = app.selected_bead.clone()
                    && selected.project_id == project_id
                {
                    app.fetch_detail(selected, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Refresh only persistent memories, raw KV entries, and budget config for a single project.
    pub fn refresh_project_memories(&mut self, project_id: String, cx: &mut Context<Self>) {
        let Some(project_cfg) = self.config.project_by_id(&project_id).cloned() else {
            return;
        };
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&project_id) else {
            return;
        };

        self.memories_loading.insert(project_id.clone());
        cx.notify();

        let knowledge_fut = actor.list_knowledge();
        let budget_fut = actor.config_get("memories.budget-chars");

        cx.spawn(async move |this, cx| {
            let knowledge_res = knowledge_fut.await;
            let budget_res = budget_fut.await;

            let _ = this.update(cx, |app, cx| {
                app.memories_loading.remove(&project_id);
                app.apply_knowledge_sync_result(&project_id, knowledge_res, budget_res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Refresh memories for any enabled repository in the active scope whose cache is older
    /// than `max_age_secs` (or has never synced yet).
    pub fn refresh_stale_memories_for_scope(&mut self, max_age_secs: i64, cx: &mut Context<Self>) {
        let now = Utc::now();
        let max_age = chrono::Duration::seconds(max_age_secs.max(0));

        let candidate_ids: Vec<String> = match &self.project_scope {
            ProjectScope::AllProjects => self
                .config
                .projects
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect(),
            ProjectScope::SingleProject(id) => self
                .config
                .project_by_id(id)
                .filter(|p| p.enabled)
                .map(|p| vec![p.id.clone()])
                .unwrap_or_default(),
        };

        for id in candidate_ids {
            if self.memories_loading.contains(&id) || self.loading_projects.contains(&id) {
                continue;
            }
            if self.store.is_memories_stale(&id, now, max_age) {
                self.refresh_project_memories(id, cx);
            }
        }
    }

    fn apply_knowledge_sync_result(
        &mut self,
        project_id: &str,
        knowledge_res: Result<crate::beads::types::KnowledgeSnapshot, crate::beads::types::BdError>,
        budget_res: Result<Option<String>, crate::beads::types::BdError>,
    ) {
        match knowledge_res {
            Ok(snapshot) => {
                let budget_chars = match budget_res {
                    Ok(raw) => raw.as_deref().and_then(parse_budget_chars),
                    Err(err) => {
                        tracing::debug!(
                            project_id,
                            error = %err,
                            "Failed to read memories.budget-chars"
                        );
                        self.store
                            .project(project_id)
                            .and_then(|p| p.memory_budget_chars)
                    }
                };
                self.store
                    .upsert_project_memories(project_id, snapshot, budget_chars, Utc::now());
            }
            Err(err) => {
                let msg = err.to_string();
                tracing::debug!(project_id, error = %msg, "Failed to sync knowledge");
                self.store.set_project_memories_error(project_id, Some(msg));
            }
        }
    }

    /// Push a non-blocking toast message to the bottom-right notification stack.
    pub fn push_toast(
        &mut self,
        level: ToastLevel,
        message: impl Into<String>,
        retry_action: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        self.toasts.push(ToastMessage {
            id,
            level,
            message: message.into(),
            retry_action,
            undo_forget: false,
        });
        if self.toasts.len() > MAX_TOASTS {
            let overflow = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(0..overflow);
        }
        cx.notify();
    }

    /// Push an informational toast with a 1-click **`Undo`** button for the last forgotten memory.
    pub fn push_undo_forget_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        self.toasts.push(ToastMessage {
            id,
            level: ToastLevel::Info,
            message: message.into(),
            retry_action: None,
            undo_forget: true,
        });
        if self.toasts.len() > MAX_TOASTS {
            let overflow = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(0..overflow);
        }
        cx.notify();
    }

    /// Dismiss a toast by its numeric ID.
    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    /// Register a local `.beads/` repository path, persist config, start runtime, and load it.
    pub fn add_project_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !path.join(".beads").exists() {
            self.push_toast(
                ToastLevel::Error,
                format!("No .beads directory found in {}", path.display()),
                None,
                cx,
            );
            return;
        }

        if let Some(existing) = self.config.project_by_path(&path).cloned() {
            self.select_project_scope(ProjectScope::SingleProject(existing.id.clone()), cx);
            self.refresh_project(existing.id, cx);
            return;
        }

        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Project")
            .to_owned();
        let prefix = infer_repo_prefix(&path);
        let color = self.config.next_color();

        let project = self
            .config
            .add_or_update_project(ProjectConfig {
                id: String::new(),
                name: name.clone(),
                path,
                color,
                pinned: false,
                enabled: true,
                prefix,
            })
            .clone();

        if let Err(err) = self.config.save() {
            tracing::warn!(error = %err, "Failed to save config after adding project");
            self.push_toast(
                ToastLevel::Warning,
                format!("Added {name}, but failed to save config: {err}"),
                None,
                cx,
            );
        }

        let bd_bin = self.bd_bin_path();
        self.start_project_runtime(&project, &bd_bin);
        self.select_project_scope(ProjectScope::SingleProject(project.id.clone()), cx);
        self.refresh_project(project.id, cx);
    }

    /// Enable the durable events journal for `project_id`, restart its watcher, and reload.
    pub fn enable_live_for_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        let Some(project_cfg) = self.config.project_by_id(&project_id).cloned() else {
            return;
        };
        let bd_bin = self.bd_bin_path();
        self.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
        let Some(actor) = self.actors.get(&project_id) else {
            return;
        };

        let enable_fut = actor.enable_events_journal();
        cx.spawn(async move |this, cx| {
            let res = enable_fut.await;
            let _ = this.update(cx, |app, cx| match res {
                Ok(()) => {
                    if let Some(mut old_watcher) = app.watchers.remove(&project_id) {
                        old_watcher.stop();
                    }
                    app.start_watcher(&project_cfg, &bd_bin);
                    app.refresh_project(project_id.clone(), cx);
                    app.push_toast(
                        ToastLevel::Success,
                        format!("Enabled live events journal for {}", project_cfg.name),
                        None,
                        cx,
                    );
                }
                Err(err) => {
                    app.push_toast(
                        ToastLevel::Error,
                        format!(
                            "Failed to enable live events for {}: {err}",
                            project_cfg.name
                        ),
                        None,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// Dismiss the `events-journal` polling upgrade banner for `project_id`.
    pub fn dismiss_polling_banner(&mut self, project_id: String, cx: &mut Context<Self>) {
        if self.dismissed_polling_banners.insert(project_id) {
            cx.notify();
        }
    }

    /// Asynchronously scan `root` for `.beads/` repos and open the Discovery Checklist Modal.
    pub fn start_folder_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.config.add_scan_root(root.clone())
            && let Err(err) = self.config.save()
        {
            tracing::warn!(error = %err, "Failed to save scan root");
        }

        self.push_toast(
            ToastLevel::Info,
            format!("Scanning {} for .beads repositories…", root.display()),
            None,
            cx,
        );

        cx.spawn(async move |this, cx| {
            let discovered =
                discover_beads_repos_async(vec![root.clone()], DEFAULT_SCAN_MAX_DEPTH).await;

            let _ = this.update(cx, |app, cx| {
                if discovered.is_empty() {
                    app.push_toast(
                        ToastLevel::Info,
                        format!("No .beads repositories found in {}", root.display()),
                        None,
                        cx,
                    );
                    return;
                }

                let existing_paths: HashSet<PathBuf> = app
                    .config
                    .projects
                    .iter()
                    .flat_map(|p| {
                        let canonical =
                            std::fs::canonicalize(&p.path).unwrap_or_else(|_| p.path.clone());
                        [p.path.clone(), canonical]
                    })
                    .collect();

                let modal = if existing_paths.is_empty() {
                    DiscoveryModalState::new(root, discovered)
                } else {
                    DiscoveryModalState::with_existing_paths(root, discovered, &existing_paths)
                };

                app.discovery_modal = Some(modal);
                app.active_pane = ActivePane::Modal;
                cx.notify();
            });
        })
        .detach();
    }

    /// Add all checked repositories from the Discovery Checklist Modal and switch to `AllProjects`.
    pub fn commit_discovery_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.discovery_modal.take() else {
            return;
        };
        if self.active_pane == ActivePane::Modal {
            self.active_pane = ActivePane::MainView;
        }
        self.focus_handle.focus(window, cx);
        self.sync_text_input_focused(window, cx);

        let selected = modal.selected_repos();
        if selected.is_empty() {
            cx.notify();
            return;
        }

        let bd_bin = self.bd_bin_path();
        let mut added_ids = Vec::new();
        let mut newly_added_count = 0usize;

        for repo in selected {
            if let Some(existing) = self.config.project_by_path(&repo.path).cloned() {
                added_ids.push(existing.id);
                continue;
            }

            let project = self
                .config
                .add_or_update_project(ProjectConfig {
                    id: String::new(),
                    name: repo.name,
                    path: repo.path,
                    color: repo.suggested_color,
                    pinned: false,
                    enabled: true,
                    prefix: repo.prefix,
                })
                .clone();

            self.start_project_runtime(&project, &bd_bin);
            added_ids.push(project.id);
            newly_added_count += 1;
        }

        if newly_added_count > 0
            && let Err(err) = self.config.save()
        {
            tracing::warn!(error = %err, "Failed to save config after discovery import");
            self.push_toast(
                ToastLevel::Warning,
                format!("Added repositories, but failed to save config: {err}"),
                None,
                cx,
            );
        }

        self.select_project_scope(ProjectScope::AllProjects, cx);
        for id in added_ids {
            self.refresh_project(id, cx);
        }

        if newly_added_count > 0 {
            let noun = if newly_added_count == 1 {
                "project"
            } else {
                "projects"
            };
            self.push_toast(
                ToastLevel::Success,
                format!("Added {newly_added_count} {noun}"),
                None,
                cx,
            );
        }

        cx.notify();
    }

    /// Dismiss the Discovery Checklist Modal without adding repositories.
    pub fn close_discovery_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.discovery_modal.take().is_some() {
            if self.active_pane == ActivePane::Modal {
                self.active_pane = ActivePane::MainView;
            }
            self.focus_handle.focus(window, cx);
            self.sync_text_input_focused(window, cx);
            cx.notify();
        }
    }

    /// Persist a custom `bd` executable path override and re-run preflight verification.
    pub fn set_custom_bd_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.config.bd_path = Some(path.clone());
        if let Err(err) = self.config.save() {
            tracing::warn!(error = %err, "Failed to save custom bd_path");
            self.push_toast(
                ToastLevel::Warning,
                format!("Failed to save bd_path: {err}"),
                None,
                cx,
            );
        }
        self.recheck_bd_preflight(cx);
    }

    /// Re-run `bd` CLI discovery and version preflight asynchronously, restarting runtime on change.
    pub fn recheck_bd_preflight(&mut self, cx: &mut Context<Self>) {
        let custom_path = self.config.bd_path.clone();
        cx.spawn(async move |this, cx| {
            let preflight = check_bd_preflight_async(custom_path).await;
            let _ = this.update(cx, |app, cx| {
                let prev_bin = app.bd_bin_path();
                app.bd_preflight = preflight;
                let next_bin = app.bd_bin_path();

                if prev_bin != next_bin {
                    app.actors = RepoActorPool::with_config(
                        next_bin.clone(),
                        app.config.human_actor.clone(),
                        RetryPolicy::default(),
                    );
                    let enabled: Vec<ProjectConfig> = app
                        .config
                        .projects
                        .iter()
                        .filter(|p| p.enabled)
                        .cloned()
                        .collect();
                    for project in &enabled {
                        app.start_project_runtime(project, &next_bin);
                    }
                    if !enabled.is_empty() {
                        app.refresh_all(cx);
                    }
                }

                match &app.bd_preflight {
                    BdPreflight::Ready { version, path } => {
                        app.push_toast(
                            ToastLevel::Success,
                            format!("Detected bd v{version} at {}", path.display()),
                            None,
                            cx,
                        );
                        if prev_bin == next_bin && !app.config.projects.is_empty() {
                            app.refresh_all(cx);
                        }
                    }
                    BdPreflight::TooOld {
                        version,
                        min_required,
                        ..
                    } => {
                        let (maj, min, pat) = *min_required;
                        app.push_toast(
                            ToastLevel::Warning,
                            format!("bd v{version} is older than required v{maj}.{min}.{pat}"),
                            None,
                            cx,
                        );
                    }
                    BdPreflight::NotFound { .. } => {
                        app.push_toast(
                            ToastLevel::Warning,
                            "Still could not find a valid `bd` binary",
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

    fn start_project_runtime(&mut self, project: &ProjectConfig, bd_bin: &std::path::Path) {
        self.actors.ensure_repo(&project.id, &project.path);
        self.start_watcher(project, bd_bin);
    }

    fn start_watcher(&mut self, project: &ProjectConfig, bd_bin: &std::path::Path) {
        if let Some(mut old) = self.watchers.remove(&project.id) {
            old.stop();
        }
        let watcher_cfg = WatcherConfig {
            poll_interval: Duration::from_secs(self.config.poll_interval_secs.max(1)),
            bd_bin: bd_bin.to_path_buf(),
            ..Default::default()
        };
        let watcher = EventsWatcher::start(
            project.id.clone(),
            project.path.clone(),
            watcher_cfg,
            self.watcher_tx.clone(),
        );
        self.watchers.insert(project.id.clone(), watcher);
    }

    fn handle_watcher_event(&mut self, event: WatcherEvent, cx: &mut Context<Self>) {
        match event {
            WatcherEvent::HealthChanged { project_id, health } => {
                self.store.set_project_health(&project_id, health);
                cx.notify();
            }
            WatcherEvent::JournalEvent { project_id, event } => {
                if self.store.apply_journal_event(&project_id, &event) {
                    cx.notify();
                }
            }
            WatcherEvent::NeedsFullReload { project_id, reason } => {
                tracing::debug!(project_id, ?reason, "Watcher requested full reload");
                self.refresh_project(project_id, cx);
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let lower_key = keystroke.key.to_ascii_lowercase();
        let cmd_or_ctrl = keystroke.modifiers.platform || keystroke.modifiers.control;
        let is_question_mark = !cmd_or_ctrl
            && (keystroke.key == "?" || (keystroke.key == "/" && keystroke.modifiers.shift));

        // Dismiss/toggle the Keyboard Shortcut Cheat Sheet directly on Esc or `?`.
        if self.shortcut_help_open {
            if lower_key == "escape" || lower_key == "esc" || is_question_mark {
                cx.stop_propagation();
                self.close_shortcut_help(window, cx);
                return;
            }
            return;
        }

        // Confirm or dismiss the Discovery Checklist Modal directly on Enter / Escape.
        if self.discovery_modal.is_some() {
            if lower_key == "enter" {
                let has_selection = self
                    .discovery_modal
                    .as_ref()
                    .is_some_and(|m| m.selected_count() > 0);
                if has_selection {
                    cx.stop_propagation();
                    self.commit_discovery_modal(window, cx);
                }
                return;
            }
            if lower_key == "escape" || lower_key == "esc" {
                cx.stop_propagation();
                self.close_discovery_modal(window, cx);
                return;
            }
        }

        let text_input_focused = self.sync_text_input_focused(window, cx);
        let Some(cmd) = classify_key_command(
            &keystroke.key,
            cmd_or_ctrl,
            self.active_pane,
            text_input_focused,
        ) else {
            return;
        };

        match cmd {
            KeyCommand::ToggleSidebar => {
                cx.stop_propagation();
                self.toggle_sidebar(cx);
            }
            KeyCommand::ToggleInspector => {
                cx.stop_propagation();
                if self.active_view != ActiveView::Knowledge {
                    self.toggle_inspector(cx);
                }
            }
            KeyCommand::RefreshAll => {
                cx.stop_propagation();
                self.refresh_all(cx);
            }
            KeyCommand::InspectorBack => {
                cx.stop_propagation();
                self.inspector_back(cx);
            }
            KeyCommand::InspectorForward => {
                cx.stop_propagation();
                self.inspector_forward(cx);
            }
            KeyCommand::OpenCommandPalette => {
                cx.stop_propagation();
                self.open_command_palette(window, cx);
            }
            KeyCommand::FindInDetails => {
                cx.stop_propagation();
                if self.active_view == ActiveView::Knowledge {
                    self.knowledge_search_input
                        .update(cx, |state, cx| state.focus(window, cx));
                    self.text_input_focused = true;
                    self.active_pane = ActivePane::MainView;
                    cx.notify();
                } else {
                    self.open_detail_find(window, cx);
                }
            }
            KeyCommand::CreateIssue => {
                cx.stop_propagation();
                if self.active_view == ActiveView::Knowledge {
                    self.open_memory_create(None, window, cx);
                } else {
                    self.open_create_modal(false, window, cx);
                }
            }
            KeyCommand::EditMemory => {
                if self.active_view == ActiveView::Knowledge
                    && self.knowledge_state.active_tab == KnowledgeTab::Memories
                    && self.knowledge_state.editor.is_none()
                {
                    let query = self.knowledge_state.search_query.trim().to_owned();
                    let groups =
                        filter_and_group_memories(&self.store, &self.project_scope, &query);
                    let flat_rows: Vec<_> = groups
                        .iter()
                        .flat_map(|g| g.items.iter().cloned())
                        .collect();
                    if let Some(target) = self
                        .knowledge_state
                        .effective_selected_memory(&flat_rows)
                        .map(|r| r.key.clone())
                    {
                        cx.stop_propagation();
                        self.open_memory_edit(target, window, cx);
                    }
                }
            }
            KeyCommand::FocusSearch => {
                cx.stop_propagation();
                if is_question_mark {
                    self.toggle_shortcut_help(window, cx);
                    return;
                }
                if self.active_view == ActiveView::Knowledge {
                    self.knowledge_search_input
                        .update(cx, |state, cx| state.focus(window, cx));
                } else {
                    self.search_input
                        .update(cx, |state, cx| state.focus(window, cx));
                }
                self.text_input_focused = true;
                cx.notify();
            }
            KeyCommand::SwitchView(view) => {
                cx.stop_propagation();
                self.set_view(view, cx);
            }
            KeyCommand::Escape => {
                if self.shortcut_help_open {
                    cx.stop_propagation();
                    self.close_shortcut_help(window, cx);
                    return;
                }
                if self.command_palette.is_some() {
                    cx.stop_propagation();
                    self.close_command_palette(window, cx);
                    return;
                }
                if self.create_edit_modal.is_some() {
                    cx.stop_propagation();
                    self.close_create_edit_modal(false, window, cx);
                    return;
                }
                if self.detail_find_open {
                    cx.stop_propagation();
                    self.close_detail_find(window, cx);
                    return;
                }
                if self.dep_link_open {
                    cx.stop_propagation();
                    self.dep_link_open = false;
                    self.dep_link_input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                    self.focus_handle.focus(window, cx);
                    self.sync_text_input_focused(window, cx);
                    cx.notify();
                    return;
                }
                if self.graph_state.connecting_from.is_some() {
                    cx.stop_propagation();
                    self.graph_state.cancel_connecting();
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Knowledge {
                    if self.knowledge_state.editor.is_some() {
                        cx.stop_propagation();
                        self.request_close_memory_editor(None, window, cx);
                        return;
                    }
                    if self.knowledge_state.pending_forget.is_some() {
                        cx.stop_propagation();
                        self.knowledge_state.pending_forget = None;
                        self.focus_handle.focus(window, cx);
                        self.sync_text_input_focused(window, cx);
                        cx.notify();
                        return;
                    }
                    if !self.knowledge_state.search_query.trim().is_empty() {
                        cx.stop_propagation();
                        self.clear_knowledge_search(window, cx);
                        self.focus_handle.focus(window, cx);
                        self.sync_text_input_focused(window, cx);
                        return;
                    }
                    if self
                        .knowledge_search_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                        || self.text_input_focused
                    {
                        cx.stop_propagation();
                        self.focus_handle.focus(window, cx);
                        self.active_pane = ActivePane::MainView;
                        self.sync_text_input_focused(window, cx);
                        cx.notify();
                        return;
                    }
                    return;
                }
                let has_popover = self.has_open_popover
                    || self.open_filter_popover.is_some()
                    || self.discovery_modal.is_some();
                let outcome = handle_escape(
                    &mut self.active_pane,
                    has_popover,
                    self.multi_selected.len(),
                    !self.filter.search_query.trim().is_empty(),
                );
                match outcome {
                    EscapeOutcome::ClosedModalOrPopover => {
                        self.discovery_modal = None;
                        self.open_filter_popover = None;
                        self.has_open_popover = false;
                        self.focus_handle.focus(window, cx);
                        self.sync_text_input_focused(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    EscapeOutcome::ClearedMultiSelect => {
                        self.multi_selected.clear();
                        cx.stop_propagation();
                        cx.notify();
                    }
                    EscapeOutcome::ClearedSearch => {
                        self.clear_search(window, cx);
                        self.focus_handle.focus(window, cx);
                        self.sync_text_input_focused(window, cx);
                        cx.stop_propagation();
                    }
                    EscapeOutcome::ReturnedFocusToMainView => {
                        self.focus_handle.focus(window, cx);
                        self.sync_text_input_focused(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    EscapeOutcome::NoOp => {
                        if self.sync_text_input_focused(window, cx) {
                            self.focus_handle.focus(window, cx);
                            self.sync_text_input_focused(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                }
            }
            KeyCommand::MoveSelectionNext => {
                if self.active_view == ActiveView::Tree && self.active_pane == ActivePane::MainView
                {
                    let rows = self.store.index().build_tree_rows(
                        &self.filter,
                        self.sort,
                        &self.expanded_nodes,
                        &self.config,
                    );
                    if let Some(next) = tree_move_next(&rows, self.selected_bead.as_ref()) {
                        cx.stop_propagation();
                        self.select_bead(Some(next), cx);
                    }
                } else if self.active_view == ActiveView::Knowledge
                    && self.active_pane == ActivePane::MainView
                    && self.knowledge_state.editor.is_none()
                    && self.knowledge_move_selection(true, cx)
                {
                    cx.stop_propagation();
                }
            }
            KeyCommand::MoveSelectionPrev => {
                if self.active_view == ActiveView::Tree && self.active_pane == ActivePane::MainView
                {
                    let rows = self.store.index().build_tree_rows(
                        &self.filter,
                        self.sort,
                        &self.expanded_nodes,
                        &self.config,
                    );
                    if let Some(prev) = tree_move_prev(&rows, self.selected_bead.as_ref()) {
                        cx.stop_propagation();
                        self.select_bead(Some(prev), cx);
                    }
                } else if self.active_view == ActiveView::Knowledge
                    && self.active_pane == ActivePane::MainView
                    && self.knowledge_state.editor.is_none()
                    && self.knowledge_move_selection(false, cx)
                {
                    cx.stop_propagation();
                }
            }
            KeyCommand::CollapseOrParent => {
                if self.active_view == ActiveView::Tree && self.active_pane == ActivePane::MainView
                {
                    let rows = self.store.index().build_tree_rows(
                        &self.filter,
                        self.sort,
                        &self.expanded_nodes,
                        &self.config,
                    );
                    let action = tree_collapse_or_parent(&rows, self.selected_bead.as_ref(), |k| {
                        self.store.index().child_to_parent.get(k).cloned()
                    });
                    match action {
                        TreeCollapseAction::Collapse(key) => {
                            cx.stop_propagation();
                            self.expanded_nodes.remove(&key);
                            cx.notify();
                        }
                        TreeCollapseAction::SelectParent(parent) => {
                            cx.stop_propagation();
                            self.select_bead(Some(parent), cx);
                        }
                        TreeCollapseAction::None => {}
                    }
                }
            }
            KeyCommand::ExpandNode => {
                if self.active_view == ActiveView::Tree && self.active_pane == ActivePane::MainView
                {
                    let rows = self.store.index().build_tree_rows(
                        &self.filter,
                        self.sort,
                        &self.expanded_nodes,
                        &self.config,
                    );
                    match tree_expand_or_child(&rows, self.selected_bead.as_ref()) {
                        TreeExpandAction::Expand(key) => {
                            cx.stop_propagation();
                            self.expanded_nodes.insert(key);
                            cx.notify();
                        }
                        TreeExpandAction::SelectFirstChild(child) => {
                            cx.stop_propagation();
                            self.select_bead(Some(child), cx);
                        }
                        TreeExpandAction::None => {}
                    }
                }
            }
            KeyCommand::ToggleMultiSelect => {
                if self.active_view == ActiveView::Tree
                    && self.active_pane == ActivePane::MainView
                    && let Some(key) = self.selected_bead.clone()
                {
                    cx.stop_propagation();
                    if !self.multi_selected.remove(&key) {
                        self.multi_selected.insert(key);
                    }
                    cx.notify();
                }
            }
            KeyCommand::FocusInspector => {
                if self.active_view == ActiveView::Tree && self.active_pane == ActivePane::MainView
                {
                    cx.stop_propagation();
                    self.inspector_visible = true;
                    self.active_pane = ActivePane::DetailInspector;
                    if let Some(key) = self.selected_bead.clone() {
                        self.fetch_detail(key, cx);
                    }
                    cx.notify();
                }
            }
            KeyCommand::OpenShortcutHelp => {
                cx.stop_propagation();
                self.toggle_shortcut_help(window, cx);
            }
        }
    }

    fn scoped_summary(&self) -> (usize, usize, usize, RepoHealth) {
        let counts = match &self.project_scope {
            ProjectScope::AllProjects => self.store.aggregate_counts(),
            ProjectScope::SingleProject(id) => self.store.project_counts(id),
        };
        let epics = self
            .store
            .index()
            .iter()
            .filter(|(key, bead)| {
                let in_scope = match &self.project_scope {
                    ProjectScope::AllProjects => true,
                    ProjectScope::SingleProject(id) => &key.project_id == id,
                };
                in_scope
                    && bead
                        .issue_type
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("epic"))
            })
            .count();

        let health = match &self.project_scope {
            ProjectScope::SingleProject(id) => self
                .store
                .project(id)
                .map(|s| s.health.clone())
                .unwrap_or(RepoHealth::Polling { reason: None }),
            ProjectScope::AllProjects => {
                let mut any_error: Option<String> = None;
                let mut any_syncing = false;
                let mut any_live = false;
                for project in self.store.projects().values() {
                    match &project.health {
                        RepoHealth::Error(msg) => {
                            if any_error.is_none() {
                                any_error = Some(msg.clone());
                            }
                        }
                        RepoHealth::Syncing => any_syncing = true,
                        RepoHealth::Live => any_live = true,
                        RepoHealth::Polling { .. } => {}
                    }
                }
                if let Some(msg) = any_error {
                    RepoHealth::Error(msg)
                } else if any_syncing {
                    RepoHealth::Syncing
                } else if any_live {
                    RepoHealth::Live
                } else {
                    RepoHealth::Polling { reason: None }
                }
            }
        };

        (counts.total, epics, counts.needs_you, health)
    }

    fn render_top_row_1(
        &self,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (_, _, needs_you_count, _) = self.scoped_summary();
        let active_project = self.active_project_config();
        let repo_count = self.config.projects.iter().filter(|p| p.enabled).count();

        let scope_label = match active_project {
            Some(project) => project.name.clone(),
            None => {
                let noun = if repo_count == 1 { "repo" } else { "repos" };
                format!("All Projects ({repo_count} {noun})")
            }
        };
        let scope_dot = active_project.map(|p| palette.project_color(p.color).0);

        let sidebar_icon = if self.sidebar_collapsed {
            IconName::PanelLeftOpen
        } else {
            IconName::PanelLeftClose
        };
        let inspector_icon = if self.inspector_visible {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_none()
            .h(px(CHROME_ROW_1_HEIGHT))
            .px_2()
            .gap_2()
            .bg(palette.bg_surface)
            .border_b_1()
            .border_color(palette.border_subtle)
            // Left: sidebar toggle + scope breadcrumb
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        Button::new("toggle-sidebar")
                            .ghost()
                            .small()
                            .icon(sidebar_icon)
                            .tooltip("Toggle Sidebar (⌘B)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sidebar(cx);
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .when_some(scope_dot, |this, dot| {
                                this.child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
                            })
                            .when(scope_dot.is_none(), |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .text_color(palette.accent_primary)
                                        .child("◈"),
                                )
                            })
                            .child(div().truncate().child(scope_label)),
                    ),
            )
            // Center: segmented view switcher (1-6)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .p(px(2.))
                    .rounded(px(7.))
                    .bg(palette.bg_sidebar)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .children(ActiveView::ALL.iter().copied().map(|view| {
                        let is_active = self.active_view == view;
                        let show_needs_badge = view == ActiveView::Focus && needs_you_count > 0;
                        let needs_style = palette.status_style("needs_you", None, false, true);

                        div()
                            .id(("view-tab", view as usize))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .h(px(28.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .bg(if is_active {
                                palette.bg_surface
                            } else {
                                Hsla::transparent_black()
                            })
                            .border_1()
                            .border_color(if is_active {
                                palette.border_subtle
                            } else {
                                Hsla::transparent_black()
                            })
                            .text_color(if is_active {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .hover(|s| {
                                if is_active {
                                    s
                                } else {
                                    s.bg(palette.bg_surface_hover)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_view(view, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(palette.text_muted)
                                    .child(view.shortcut_digit()),
                            )
                            .child(view.label())
                            .when(show_needs_badge, |this| {
                                this.child(
                                    div()
                                        .px_1p5()
                                        .rounded_full()
                                        .bg(needs_style.pill_bg)
                                        .border_1()
                                        .border_color(needs_style.pill_border)
                                        .text_color(needs_style.pill_text)
                                        .text_size(px(11.))
                                        .child(format!("{needs_you_count}")),
                                )
                            })
                    })),
            )
            // Right: + Create (or + Remember on View 6), Resume draft pill, ⌘K search pill, Refresh, Inspector toggle
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(if self.active_view == ActiveView::Knowledge {
                        Button::new("toolbar-remember-btn")
                            .primary()
                            .small()
                            .h(px(28.))
                            .text_size(px(13.))
                            .icon(IconName::Plus)
                            .label("Remember")
                            .tooltip("Remember New Memory (n)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_memory_create(None, window, cx);
                            }))
                            .into_any_element()
                    } else {
                        Button::new("create-issue")
                            .primary()
                            .small()
                            .h(px(28.))
                            .text_size(px(13.))
                            .icon(IconName::Plus)
                            .label("Create")
                            .tooltip("Create Issue (n)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_create_modal(false, window, cx);
                            }))
                            .into_any_element()
                    })
                    .when(
                        self.active_view != ActiveView::Knowledge
                            && self.saved_create_draft.is_some(),
                        |this| {
                            this.child(
                                div()
                                    .id("resume-draft-pill")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .h(px(28.))
                                    .px_2p5()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(palette.accent_primary.alpha(0.45))
                                    .bg(palette.bg_selected)
                                    .text_size(px(12.5))
                                    .text_color(palette.accent_primary)
                                    .cursor_pointer()
                                    .hover(|s| s.border_color(palette.accent_primary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_create_modal(true, window, cx);
                                    }))
                                    .child("◌")
                                    .child("Resume draft"),
                            )
                        },
                    )
                    .child(
                        div()
                            .id("command-palette-pill")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .h(px(28.))
                            .px_2p5()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(palette.border_subtle)
                            .bg(palette.bg_sidebar)
                            .text_size(px(13.))
                            .text_color(palette.text_muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_command_palette(window, cx);
                            }))
                            .child(IconName::Search)
                            .child("⌘K"),
                    )
                    .child(
                        Button::new("refresh-all")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .loading(!self.loading_projects.is_empty())
                            .tooltip("Refresh All (⌘R)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_all(cx);
                            })),
                    )
                    .when(self.active_view != ActiveView::Knowledge, |this| {
                        this.child(
                            Button::new("toggle-inspector")
                                .ghost()
                                .small()
                                .icon(inspector_icon)
                                .tooltip("Toggle Inspector (⌘\\)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_inspector(cx);
                                })),
                        )
                    }),
            )
    }

    fn render_top_row_2(
        &self,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (total_count, epic_count, _, health) = self.scoped_summary();
        let (health_glyph, health_label, health_color) = match health {
            RepoHealth::Live => ("●", "Live", palette.live_dot),
            RepoHealth::Syncing => ("◐", "Syncing", palette.accent_primary),
            RepoHealth::Polling { .. } => ("○", "Polling", palette.text_muted),
            RepoHealth::Error(_) => ("⚠", "Error", palette.error_accent),
        };

        let origin_label = match self.filter.origin {
            OriginFilter::All => "Origin",
            OriginFilter::Human => "Human",
            OriginFilter::Agent => "Agent",
        };
        let hide_closed = self.filter.hide_closed;

        let status_active = self.filter.status != StatusFilter::All;
        let status_label = match &self.filter.status {
            StatusFilter::All => "Status".to_owned(),
            StatusFilter::OpenOnly => "Status: Open".to_owned(),
            StatusFilter::Specific(list) if list.len() == 1 => {
                format!("Status: {}", humanize_filter_label(&list[0]))
            }
            StatusFilter::Specific(list) => format!("Status ({})", list.len()),
        };

        let prio_active = !self.filter.priorities.is_empty();
        let prio_label = match self.filter.priorities.as_slice() {
            [] => "Priority".to_owned(),
            [p] => format!("P{p}"),
            list => format!("Priority ({})", list.len()),
        };

        let type_active = !self.filter.issue_types.is_empty();
        let type_label = match self.filter.issue_types.as_slice() {
            [] => "Type".to_owned(),
            [t] => format!("Type: {}", humanize_filter_label(t)),
            list => format!("Type ({})", list.len()),
        };

        let label_active = !self.filter.labels.is_empty();
        let label_label = match self.filter.labels.as_slice() {
            [] => "Label".to_owned(),
            [l] => format!("Label: {l}"),
            list => format!("Label ({})", list.len()),
        };

        div()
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
            // Left: live search input + interactive filter pills + Hide Closed toggle
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(
                        div().w(px(172.)).flex_none().child(
                            Input::new(&self.search_input)
                                .small()
                                .prefix(IconName::Search)
                                .cleanable(true),
                        ),
                    )
                    .child(self.render_filter_pill(
                        "filter-status",
                        FilterPopoverKind::Status,
                        status_label,
                        status_active,
                        palette,
                        cx,
                    ))
                    .child(self.render_filter_pill(
                        "filter-priority",
                        FilterPopoverKind::Priority,
                        prio_label,
                        prio_active,
                        palette,
                        cx,
                    ))
                    .child(self.render_filter_pill(
                        "filter-type",
                        FilterPopoverKind::Type,
                        type_label,
                        type_active,
                        palette,
                        cx,
                    ))
                    .child(self.render_filter_pill(
                        "filter-label",
                        FilterPopoverKind::Label,
                        label_label,
                        label_active,
                        palette,
                        cx,
                    ))
                    .child(
                        div()
                            .id("filter-origin")
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if self.filter.origin != OriginFilter::All {
                                palette.accent_primary
                            } else {
                                palette.border_subtle
                            })
                            .bg(if self.filter.origin != OriginFilter::All {
                                palette.bg_selected
                            } else {
                                palette.bg_surface
                            })
                            .text_size(px(12.5))
                            .text_color(if self.filter.origin != OriginFilter::All {
                                palette.accent_primary
                            } else {
                                palette.text_secondary
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.filter.origin = match this.filter.origin {
                                    OriginFilter::All => OriginFilter::Human,
                                    OriginFilter::Human => OriginFilter::Agent,
                                    OriginFilter::Agent => OriginFilter::All,
                                };
                                cx.notify();
                            }))
                            .child(origin_label),
                    )
                    .child(
                        div()
                            .id("toggle-hide-closed")
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .gap_1()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if hide_closed {
                                palette.accent_primary
                            } else {
                                palette.border_subtle
                            })
                            .bg(if hide_closed {
                                palette.bg_selected
                            } else {
                                palette.bg_surface
                            })
                            .text_size(px(12.5))
                            .text_color(if hide_closed {
                                palette.accent_primary
                            } else {
                                palette.text_secondary
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.filter.hide_closed = !this.filter.hide_closed;
                                cx.notify();
                            }))
                            .child(if hide_closed {
                                "Closed hidden"
                            } else {
                                "Hide closed"
                            }),
                    )
                    .when(self.filter.is_active(), |this| {
                        this.child(
                            div()
                                .id("reset-filters")
                                .flex_none()
                                .px_1p5()
                                .text_size(px(12.5))
                                .text_color(palette.accent_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.filter.reset();
                                    this.open_filter_popover = None;
                                    this.clear_search(window, cx);
                                }))
                                .child("Reset"),
                        )
                    }),
            )
            // Right: live count summary (theme toggle lives in sidebar footer)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap_2()
                    .text_size(px(12.5))
                    .text_color(palette.text_muted)
                    .child(format!("{total_count} issues · {epic_count} epics ·"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .text_color(health_color)
                            .child(health_glyph)
                            .child(health_label),
                    ),
            )
    }

    fn render_filter_pill(
        &self,
        id: &'static str,
        kind: FilterPopoverKind,
        label: String,
        active: bool,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_open = self.open_filter_popover == Some(kind);
        let highlighted = active || is_open;

        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .gap_1()
            .h(px(26.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(if highlighted {
                palette.accent_primary
            } else {
                palette.border_subtle
            })
            .bg(if highlighted {
                palette.bg_selected
            } else {
                palette.bg_surface
            })
            .text_size(px(12.5))
            .text_color(if highlighted {
                palette.accent_primary
            } else {
                palette.text_secondary
            })
            .cursor_pointer()
            .hover(|s| s.bg(palette.bg_surface_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.open_filter_popover == Some(kind) {
                    this.open_filter_popover = None;
                } else {
                    this.open_filter_popover = Some(kind);
                }
                cx.notify();
            }))
            .child(label)
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(if highlighted {
                        palette.accent_primary
                    } else {
                        palette.text_muted
                    })
                    .child(if is_open { "▴" } else { "▾" }),
            )
    }

    fn render_filter_popover(
        &self,
        kind: FilterPopoverKind,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (title, left_offset) = match kind {
            FilterPopoverKind::Status => ("STATUS", px(188.)),
            FilterPopoverKind::Priority => ("PRIORITY", px(252.)),
            FilterPopoverKind::Type => ("TYPE", px(320.)),
            FilterPopoverKind::Label => ("LABEL", px(378.)),
        };

        let mut list = div()
            .id("filter-popover-list")
            .flex()
            .flex_col()
            .gap_0p5()
            .max_h(px(260.))
            .overflow_y_scroll();

        match kind {
            FilterPopoverKind::Status => {
                let open_only_active = self.filter.status == StatusFilter::OpenOnly;
                list = list.child(
                    div()
                        .id("filter-opt-status-open-only")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .h(px(26.))
                        .px_2()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .bg(if open_only_active {
                            palette.bg_selected
                        } else {
                            Hsla::transparent_black()
                        })
                        .hover(|s| s.bg(palette.bg_surface_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filter.status = if this.filter.status == StatusFilter::OpenOnly {
                                StatusFilter::All
                            } else {
                                StatusFilter::OpenOnly
                            };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_primary)
                                .child("Open only"),
                        )
                        .when(open_only_active, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.accent_primary)
                                    .child("✓"),
                            )
                        }),
                );
                list = list.child(div().h(px(1.)).my_0p5().bg(palette.border_subtle));

                let options = self.collect_all_status_filter_options();
                for (idx, (raw, label, cat)) in options.into_iter().enumerate() {
                    let selected = match &self.filter.status {
                        StatusFilter::Specific(list) => {
                            list.iter().any(|s| s.eq_ignore_ascii_case(&raw))
                        }
                        _ => false,
                    };
                    let style = palette.status_style(&raw, Some(cat), false, false);
                    let raw_for_click = raw.clone();

                    list = list.child(
                        div()
                            .id(("filter-opt-status", idx))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(if selected {
                                palette.bg_selected
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                toggle_status_filter(&mut this.filter.status, &raw_for_click);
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
                                        div()
                                            .text_size(px(12.))
                                            .text_color(style.glyph_color)
                                            .child(style.glyph),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(palette.text_primary)
                                            .child(label),
                                    ),
                            )
                            .when(selected, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.accent_primary)
                                        .child("✓"),
                                )
                            }),
                    );
                }
            }
            FilterPopoverKind::Priority => {
                for prio in 0u8..=4u8 {
                    let selected = self.filter.priorities.contains(&prio);
                    let style = palette.priority_style(prio, false);
                    list = list.child(
                        div()
                            .id(("filter-opt-prio", prio as usize))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(if selected {
                                palette.bg_selected
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                toggle_priority_filter(&mut this.filter.priorities, prio);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .h(px(16.))
                                            .px(px(5.))
                                            .rounded(px(4.))
                                            .bg(style.bg)
                                            .border_1()
                                            .border_color(style.border)
                                            .text_size(px(10.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(style.text)
                                            .child(style.label),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_primary)
                                            .child(priority_name(prio)),
                                    ),
                            )
                            .when(selected, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.accent_primary)
                                        .child("✓"),
                                )
                            }),
                    );
                }
            }
            FilterPopoverKind::Type => {
                let options = self.collect_all_type_filter_options();
                for (idx, issue_type) in options.into_iter().enumerate() {
                    let selected = self
                        .filter
                        .issue_types
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(&issue_type));
                    let raw_for_click = issue_type.clone();
                    let label = humanize_filter_label(&issue_type);
                    list = list.child(
                        div()
                            .id(("filter-opt-type", idx))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(if selected {
                                palette.bg_selected
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(|s| s.bg(palette.bg_surface_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                toggle_string_filter(&mut this.filter.issue_types, &raw_for_click);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text_primary)
                                    .child(label),
                            )
                            .when(selected, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.accent_primary)
                                        .child("✓"),
                                )
                            }),
                    );
                }
            }
            FilterPopoverKind::Label => {
                let options = self.collect_all_label_filter_options();
                if options.is_empty() {
                    list = list.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("No labels found"),
                    );
                } else {
                    for (idx, label) in options.into_iter().enumerate() {
                        let selected = self
                            .filter
                            .labels
                            .iter()
                            .any(|l| l.eq_ignore_ascii_case(&label));
                        let raw_for_click = label.clone();
                        list = list.child(
                            div()
                                .id(("filter-opt-label", idx))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .h(px(26.))
                                .px_2()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .bg(if selected {
                                    palette.bg_selected
                                } else {
                                    Hsla::transparent_black()
                                })
                                .hover(|s| s.bg(palette.bg_surface_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    toggle_string_filter(&mut this.filter.labels, &raw_for_click);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text_primary)
                                        .child(label),
                                )
                                .when(selected, |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.accent_primary)
                                            .child("✓"),
                                    )
                                }),
                        );
                    }
                }
            }
        }

        div()
            .id("filter-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.open_filter_popover = None;
                    this.focus_handle.focus(window, cx);
                    this.sync_text_input_focused(window, cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("filter-popover-card")
                    .absolute()
                    .top(px(CHROME_ROW_1_HEIGHT + CHROME_ROW_2_HEIGHT + 2.0))
                    .left(left_offset)
                    .w(px(220.))
                    .p_1p5()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded(px(8.))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border_strong)
                    .shadow_md()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_muted)
                                    .child(SharedString::new_static(title)),
                            )
                            .child(
                                div()
                                    .id("filter-popover-clear")
                                    .text_size(px(11.))
                                    .text_color(palette.accent_primary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        match kind {
                                            FilterPopoverKind::Status => {
                                                this.filter.status = StatusFilter::All;
                                            }
                                            FilterPopoverKind::Priority => {
                                                this.filter.priorities.clear();
                                            }
                                            FilterPopoverKind::Type => {
                                                this.filter.issue_types.clear();
                                            }
                                            FilterPopoverKind::Label => {
                                                this.filter.labels.clear();
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child("Clear"),
                            ),
                    )
                    .child(list),
            )
    }

    fn collect_all_status_filter_options(&self) -> Vec<(String, String, StatusCategory)> {
        let mut opts = vec![
            ("open".to_owned(), "Open".to_owned(), StatusCategory::Active),
            (
                "in_progress".to_owned(),
                "In Progress".to_owned(),
                StatusCategory::Wip,
            ),
            (
                "blocked".to_owned(),
                "Blocked".to_owned(),
                StatusCategory::Wip,
            ),
            (
                "deferred".to_owned(),
                "Deferred".to_owned(),
                StatusCategory::Frozen,
            ),
            (
                "closed".to_owned(),
                "Closed".to_owned(),
                StatusCategory::Done,
            ),
        ];

        for project in self.store.projects().values() {
            for def in &project.statuses {
                let trimmed = def.name.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if opts
                    .iter()
                    .any(|(existing, _, _)| existing.eq_ignore_ascii_case(trimmed))
                {
                    continue;
                }
                opts.push((
                    trimmed.to_owned(),
                    humanize_filter_label(trimmed),
                    def.category,
                ));
            }
        }

        opts
    }

    fn collect_all_type_filter_options(&self) -> Vec<String> {
        let mut opts: Vec<String> = vec![
            "task".to_owned(),
            "bug".to_owned(),
            "feature".to_owned(),
            "epic".to_owned(),
            "chore".to_owned(),
        ];
        for project in self.store.projects().values() {
            for t in &project.types {
                let trimmed = t.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if opts
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(trimmed))
                {
                    continue;
                }
                opts.push(trimmed.to_owned());
            }
        }
        opts
    }

    fn collect_all_label_filter_options(&self) -> Vec<String> {
        let mut set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (_, bead) in self.store.index().iter() {
            for label in &bead.labels {
                let trimmed = label.trim();
                if !trimmed.is_empty() {
                    set.insert(trimmed.to_owned());
                }
            }
        }
        set.into_iter().collect()
    }

    fn render_center_pane(
        &self,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_empty_workspace = self.config.projects.is_empty();
        let is_knowledge = self.active_view == ActiveView::Knowledge;
        let banners = render_workspace_banners(self, palette, cx);
        let filter_popover = (!is_knowledge)
            .then_some(self.open_filter_popover)
            .flatten()
            .map(|kind| self.render_filter_popover(kind, palette, cx));
        let row_2 = if is_knowledge {
            knowledge_view::render_knowledge_toolbar(self, palette, cx).into_any_element()
        } else {
            self.render_top_row_2(palette, cx).into_any_element()
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(palette.bg_canvas)
            .child(self.render_top_row_1(palette, cx))
            .child(row_2)
            .when_some(banners, |this, el| this.child(el))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(is_empty_workspace, |this| {
                        this.child(render_welcome_canvas(self, palette, cx))
                    })
                    .when(!is_empty_workspace, |this| {
                        this.child(render_active_view(self, palette, cx))
                    })
                    .when(!self.toasts.is_empty(), |this| {
                        this.child(self.render_toast_stack(palette, cx))
                    }),
            )
            .when_some(filter_popover, |this, overlay| this.child(overlay))
    }

    fn render_toast_stack(
        &self,
        palette: &BeadPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .absolute()
            .right_3()
            .bottom_3()
            .flex()
            .flex_col()
            .gap_1p5()
            .w(px(320.))
            .children(self.toasts.iter().map(|toast| {
                let (accent, glyph) = match toast.level {
                    ToastLevel::Info => (palette.accent_primary, "ℹ"),
                    ToastLevel::Success => (palette.live_dot, "✓"),
                    ToastLevel::Warning => (palette.warning_accent, "⚠"),
                    ToastLevel::Error => (palette.error_accent, "⊘"),
                };
                let toast_id = toast.id;
                let retry_project = toast.retry_action.clone();
                let show_undo = toast.undo_forget && self.knowledge_state.last_forgotten.is_some();

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(accent.alpha(0.45))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(div().text_color(accent).text_xs().child(glyph))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_primary)
                                    .child(toast.message.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .gap_1()
                            .when(show_undo, |this| {
                                this.child(
                                    Button::new(("toast-undo", toast_id))
                                        .outline()
                                        .small()
                                        .label("Undo")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.dismiss_toast(toast_id, cx);
                                            this.undo_last_forget(window, cx);
                                        })),
                                )
                            })
                            .when_some(retry_project, |this, project_id| {
                                this.child(
                                    Button::new(("toast-retry", toast_id))
                                        .ghost()
                                        .xsmall()
                                        .compact()
                                        .label("Retry")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.dismiss_toast(toast_id, cx);
                                            this.refresh_project(project_id.clone(), cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new(("toast-dismiss", toast_id))
                                    .ghost()
                                    .xsmall()
                                    .compact()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dismiss_toast(toast_id, cx);
                                    })),
                            ),
                    )
            }))
    }
}

impl Focusable for BeadboardApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for BeadboardApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = BeadPalette::from_app(cx);
        let effective_inspector_visible =
            self.inspector_visible && self.active_view != ActiveView::Knowledge;
        let center = self.render_center_pane(&palette, cx);
        let inspector = render_detail_inspector(self, &palette, cx);
        let sidebar = render_sidebar(self, &palette, cx);

        let body = if self.sidebar_collapsed {
            div()
                .flex()
                .flex_row()
                .size_full()
                .child(
                    div()
                        .flex_none()
                        .w(px(SIDEBAR_RAIL_WIDTH))
                        .h_full()
                        .child(sidebar),
                )
                .child(
                    div().flex_1().min_w_0().h_full().child(
                        h_resizable("center-inspector-panes")
                            .child(resizable_panel().child(center))
                            .child(
                                resizable_panel()
                                    .size(px(INSPECTOR_DEFAULT_WIDTH))
                                    .size_range(px(INSPECTOR_MIN_WIDTH)..px(INSPECTOR_MAX_WIDTH))
                                    .fixed()
                                    .visible(effective_inspector_visible)
                                    .child(inspector),
                            ),
                    ),
                )
                .into_any_element()
        } else {
            h_resizable("workspace-panes")
                .child(
                    resizable_panel()
                        .size(px(SIDEBAR_EXPANDED_WIDTH))
                        .size_range(px(SIDEBAR_MIN_WIDTH)..px(SIDEBAR_MAX_WIDTH))
                        .fixed()
                        .child(sidebar),
                )
                .child(resizable_panel().child(center))
                .child(
                    resizable_panel()
                        .size(px(INSPECTOR_DEFAULT_WIDTH))
                        .size_range(px(INSPECTOR_MIN_WIDTH)..px(INSPECTOR_MAX_WIDTH))
                        .fixed()
                        .visible(effective_inspector_visible)
                        .child(inspector),
                )
                .into_any_element()
        };

        let discovery_overlay = self
            .discovery_modal
            .as_ref()
            .map(|modal| render_discovery_modal(modal, &palette, cx));
        let create_edit_overlay = self
            .create_edit_modal
            .as_ref()
            .map(|modal| render_create_edit_modal(self, modal, &palette, cx));
        let command_palette_overlay = self
            .command_palette
            .as_ref()
            .map(|ps| render_command_palette(ps, &palette, cx));
        let shortcut_help_overlay = self
            .shortcut_help_open
            .then(|| render_shortcut_help_modal(&palette, cx));

        div()
            .id("beadboard-app-shell")
            .relative()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .bg(palette.bg_canvas)
            .text_color(palette.text_primary)
            .child(body)
            .when_some(discovery_overlay, |this, overlay| this.child(overlay))
            .when_some(create_edit_overlay, |this, overlay| this.child(overlay))
            .when_some(command_palette_overlay, |this, overlay| this.child(overlay))
            .when_some(shortcut_help_overlay, |this, overlay| this.child(overlay))
    }
}

/// Toggle `status` inside a [`StatusFilter`] (multi-select within `Specific`).
/// Removing the last selected status reverts to [`StatusFilter::All`].
pub fn toggle_status_filter(filter: &mut StatusFilter, status: &str) {
    let trimmed = status.trim();
    if trimmed.is_empty() {
        return;
    }
    match filter {
        StatusFilter::All | StatusFilter::OpenOnly => {
            *filter = StatusFilter::Specific(vec![trimmed.to_owned()]);
        }
        StatusFilter::Specific(list) => {
            if let Some(pos) = list.iter().position(|s| s.eq_ignore_ascii_case(trimmed)) {
                list.remove(pos);
                if list.is_empty() {
                    *filter = StatusFilter::All;
                }
            } else {
                list.push(trimmed.to_owned());
            }
        }
    }
}

/// Toggle a priority (`0`–`4`) inside the filter list, keeping values sorted.
pub fn toggle_priority_filter(priorities: &mut Vec<u8>, priority: u8) {
    if let Some(pos) = priorities.iter().position(|&p| p == priority) {
        priorities.remove(pos);
    } else {
        priorities.push(priority);
        priorities.sort_unstable();
    }
}

/// Toggle a string value (issue type or label) case-insensitively inside a filter list.
pub fn toggle_string_filter(values: &mut Vec<String>, target: &str) {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(pos) = values.iter().position(|v| v.eq_ignore_ascii_case(trimmed)) {
        values.remove(pos);
    } else {
        values.push(trimmed.to_owned());
    }
}

fn humanize_filter_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, part) in raw.split(['_', '-']).filter(|p| !p.is_empty()).enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() { raw.to_owned() } else { out }
}

fn parse_budget_chars(raw: &str) -> Option<usize> {
    raw.trim().parse::<usize>().ok().filter(|&n| n > 0)
}

fn priority_name(priority: u8) -> &'static str {
    match priority {
        0 => "Critical",
        1 => "High",
        2 => "Medium",
        3 => "Low",
        _ => "Backlog",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_status_filter_transitions_between_all_and_specific() {
        let mut f = StatusFilter::All;
        toggle_status_filter(&mut f, "open");
        assert_eq!(f, StatusFilter::Specific(vec!["open".to_owned()]));

        toggle_status_filter(&mut f, "in_review");
        assert_eq!(
            f,
            StatusFilter::Specific(vec!["open".to_owned(), "in_review".to_owned()])
        );

        // Case-insensitive removal
        toggle_status_filter(&mut f, "OPEN");
        assert_eq!(f, StatusFilter::Specific(vec!["in_review".to_owned()]));

        // Removing last reverts to All
        toggle_status_filter(&mut f, "in_review");
        assert_eq!(f, StatusFilter::All);

        // From OpenOnly replaces with Specific
        let mut f2 = StatusFilter::OpenOnly;
        toggle_status_filter(&mut f2, "closed");
        assert_eq!(f2, StatusFilter::Specific(vec!["closed".to_owned()]));
    }

    #[test]
    fn toggle_priority_and_string_filters_sort_and_deduplicate() {
        let mut prios = Vec::new();
        toggle_priority_filter(&mut prios, 3);
        toggle_priority_filter(&mut prios, 0);
        toggle_priority_filter(&mut prios, 2);
        assert_eq!(prios, vec![0, 2, 3]);
        toggle_priority_filter(&mut prios, 2);
        assert_eq!(prios, vec![0, 3]);

        let mut types = Vec::new();
        toggle_string_filter(&mut types, "bug");
        toggle_string_filter(&mut types, "feature");
        assert_eq!(types, vec!["bug".to_owned(), "feature".to_owned()]);
        toggle_string_filter(&mut types, "BUG");
        assert_eq!(types, vec!["feature".to_owned()]);
        toggle_string_filter(&mut types, "   ");
        assert_eq!(types, vec!["feature".to_owned()]);
    }
}
