//! Create & Edit Issue modal with native GPUI text inputs and dirty draft preservation.

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::beads::client::normalize_dep_id;
use crate::beads::types::{Bead, BeadKey, CreateBeadInput, UpdateBeadInput};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::theme::BeadPalette;

/// Built-in issue types always offered in the inline type pill picker.
pub const BUILTIN_ISSUE_TYPES: &[&str] = &["task", "bug", "feature", "epic", "chore"];

/// Whether the modal is authoring a new bead or editing an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreateEditMode {
    Create,
    Edit(BeadKey),
}

/// Active tab in the multi-line Markdown editor section of the modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DescriptionTab {
    #[default]
    Description,
    Design,
    AcceptanceCriteria,
    Notes,
}

impl DescriptionTab {
    pub const ALL: [Self; 4] = [
        Self::Description,
        Self::Design,
        Self::AcceptanceCriteria,
        Self::Notes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Description => "Description",
            Self::Design => "Design",
            Self::AcceptanceCriteria => "Acceptance Criteria",
            Self::Notes => "Notes",
        }
    }
}

/// Plain serializable draft data preserved across accidental modal dismissal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateDraft {
    pub target_project_id: String,
    pub title: String,
    pub issue_type: String,
    pub priority: u8,
    pub parent_epic: Option<String>,
    pub assignee: String,
    pub labels_raw: String,
    pub deps_raw: String,
    pub start_in_backlog: bool,
    pub description: String,
    pub design: String,
    pub acceptance_criteria: String,
    pub notes: String,
}

impl Default for CreateDraft {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl CreateDraft {
    /// Create a fresh default draft targeting `target_project_id`.
    pub fn new(target_project_id: impl Into<String>) -> Self {
        Self {
            target_project_id: target_project_id.into(),
            title: String::new(),
            issue_type: "task".to_owned(),
            priority: 2,
            parent_epic: None,
            assignee: String::new(),
            labels_raw: String::new(),
            deps_raw: String::new(),
            start_in_backlog: false,
            description: String::new(),
            design: String::new(),
            acceptance_criteria: String::new(),
            notes: String::new(),
        }
    }

    /// Pre-populate a draft from an existing bead for Edit mode.
    pub fn from_bead(project_id: impl Into<String>, bead: &Bead) -> Self {
        let deps_raw = bead
            .dependencies
            .iter()
            .filter(|d| !d.depends_on_id.trim().is_empty() && d.dep_type != "parent-child")
            .map(|d| {
                let target = normalize_dep_id(&d.depends_on_id);
                if d.dep_type.trim().is_empty() {
                    target
                } else {
                    format!("{}:{target}", d.dep_type.trim())
                }
            })
            .collect::<Vec<_>>()
            .join(", ");

        let start_in_backlog = bead.status.eq_ignore_ascii_case("deferred")
            || bead.status.eq_ignore_ascii_case("backlog");

        Self {
            target_project_id: project_id.into(),
            title: bead.title.clone(),
            issue_type: bead
                .issue_type
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "task".to_owned()),
            priority: bead.priority.min(4),
            parent_epic: bead.parent.clone().filter(|p| !p.trim().is_empty()),
            assignee: bead.assignee.clone().unwrap_or_default(),
            labels_raw: bead.labels.join(", "),
            deps_raw,
            start_in_backlog,
            description: bead.description.clone().unwrap_or_default(),
            design: bead.design.clone().unwrap_or_default(),
            acceptance_criteria: bead.acceptance_criteria.clone().unwrap_or_default(),
            notes: bead.notes.clone().unwrap_or_default(),
        }
    }

    /// Returns `true` when any field differs from a pristine default draft.
    pub fn is_dirty(&self) -> bool {
        !self.title.trim().is_empty()
            || !self.description.trim().is_empty()
            || !self.design.trim().is_empty()
            || !self.acceptance_criteria.trim().is_empty()
            || !self.notes.trim().is_empty()
            || !self.assignee.trim().is_empty()
            || !self.labels_raw.trim().is_empty()
            || !self.deps_raw.trim().is_empty()
            || self
                .parent_epic
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
            || self.start_in_backlog
            || (!self.issue_type.trim().is_empty() && !self.issue_type.eq_ignore_ascii_case("task"))
            || self.priority != 2
    }

    /// Parse comma-separated labels, trimming whitespace and deduplicating while preserving order.
    pub fn parse_labels(&self) -> Vec<String> {
        parse_comma_list(&self.labels_raw, false)
    }

    /// Parse comma-separated dependency specs (`type:id` or bare `id`), skipping invalid entries.
    pub fn parse_deps(&self) -> Vec<String> {
        parse_comma_list(&self.deps_raw, true)
    }

    /// Convert this draft into a [`CreateBeadInput`] suitable for `RepoActor::create`.
    pub fn to_create_input(&self) -> CreateBeadInput {
        let mut input = CreateBeadInput::new(self.title.trim());

        let issue_type = self.issue_type.trim();
        if !issue_type.is_empty() {
            input = input.issue_type(issue_type);
        }

        input = input.priority(self.priority.min(4));

        if let Some(desc) = non_empty_trimmed(&self.description) {
            input = input.description(desc);
        }
        if let Some(design) = non_empty_trimmed(&self.design) {
            input = input.design(design);
        }
        if let Some(acceptance) = non_empty_trimmed(&self.acceptance_criteria) {
            input = input.acceptance_criteria(acceptance);
        }
        if let Some(notes) = non_empty_trimmed(&self.notes) {
            input = input.notes(notes);
        }
        if let Some(assignee) = non_empty_trimmed(&self.assignee) {
            input = input.assignee(assignee);
        }
        if let Some(parent) = self.parent_epic.as_deref().and_then(non_empty_trimmed) {
            input = input.parent(parent);
        }
        if self.start_in_backlog {
            input = input.status("deferred");
        }

        let labels = self.parse_labels();
        if !labels.is_empty() {
            input = input.labels(labels);
        }

        let deps = self.parse_deps();
        if !deps.is_empty() {
            input = input.deps(deps);
        }

        input
    }

    /// Compute a minimal [`UpdateBeadInput`] diff against `original`.
    pub fn to_update_input(&self, original: &Bead) -> UpdateBeadInput {
        let mut input = UpdateBeadInput::new();

        let title = self.title.trim();
        if !title.is_empty() && title != original.title {
            input = input.title(title);
        }

        let next_type = self.issue_type.trim();
        let orig_type = original.issue_type.as_deref().unwrap_or("task").trim();
        if !next_type.is_empty() && next_type != orig_type {
            input = input.issue_type(next_type);
        }

        let next_prio = self.priority.min(4);
        if next_prio != original.priority {
            input = input.priority(next_prio);
        }

        let orig_desc = original.description.as_deref().unwrap_or("").trim();
        if self.description.trim() != orig_desc {
            input = input.description(self.description.trim());
        }

        let orig_design = original.design.as_deref().unwrap_or("").trim();
        if self.design.trim() != orig_design {
            input = input.design(self.design.trim());
        }

        let orig_acc = original.acceptance_criteria.as_deref().unwrap_or("").trim();
        if self.acceptance_criteria.trim() != orig_acc {
            input = input.acceptance_criteria(self.acceptance_criteria.trim());
        }

        let orig_notes = original.notes.as_deref().unwrap_or("").trim();
        if self.notes.trim() != orig_notes {
            input = input.notes(self.notes.trim());
        }

        let orig_assignee = original.assignee.as_deref().unwrap_or("").trim();
        if self.assignee.trim() != orig_assignee {
            input = input.assignee(self.assignee.trim());
        }

        let next_parent = self.parent_epic.as_deref().unwrap_or("").trim();
        let orig_parent = original.parent.as_deref().unwrap_or("").trim();
        if next_parent != orig_parent {
            input = input.parent(next_parent);
        }

        let was_backlog = original.status.eq_ignore_ascii_case("deferred")
            || original.status.eq_ignore_ascii_case("backlog");
        if self.start_in_backlog && !was_backlog {
            input = input.status("deferred");
        } else if !self.start_in_backlog && was_backlog {
            input = input.status("open");
        }

        let next_labels = self.parse_labels();
        let orig_set: HashSet<&str> = original.labels.iter().map(String::as_str).collect();
        let next_set: HashSet<&str> = next_labels.iter().map(String::as_str).collect();

        for label in &next_labels {
            if !orig_set.contains(label.as_str()) {
                input = input.add_label(label.clone());
            }
        }
        for label in &original.labels {
            if !next_set.contains(label.as_str()) {
                input = input.remove_label(label.clone());
            }
        }

        input
    }

    /// Return dependencies present in this draft that do not already exist on `original`.
    /// Each entry is `(dep_type_opt, depends_on_id)`.
    pub fn added_deps(&self, original: &Bead) -> Vec<(Option<String>, String)> {
        let existing: HashSet<String> = original
            .dependencies
            .iter()
            .filter(|d| d.dep_type != "parent-child")
            .map(|d| normalize_dep_id(&d.depends_on_id))
            .collect();

        self.parse_deps()
            .into_iter()
            .filter_map(|raw| {
                let (dep_type, target) = split_dep_spec(&raw);
                if target.is_empty() || existing.contains(&target) {
                    None
                } else {
                    Some((dep_type, target))
                }
            })
            .collect()
    }
}

/// Live UI state for the Create / Edit Issue modal.
pub struct CreateEditModalState {
    pub mode: CreateEditMode,
    pub draft: CreateDraft,
    pub active_tab: DescriptionTab,
    pub show_parent_picker: bool,
    pub submitting: bool,
    pub error: Option<String>,
    pub original_bead: Option<Bead>,

    pub title_input: Entity<InputState>,
    pub description_input: Entity<TextareaState>,
    pub design_input: Entity<TextareaState>,
    pub acceptance_input: Entity<TextareaState>,
    pub notes_input: Entity<TextareaState>,
    pub assignee_input: Entity<InputState>,
    pub labels_input: Entity<InputState>,
    pub deps_input: Entity<InputState>,

    _subscriptions: Vec<Subscription>,
}

impl CreateEditModalState {
    /// Construct a new modal backed by native `gpui_kit::component::input` entities.
    pub fn new(
        mode: CreateEditMode,
        draft: CreateDraft,
        original_bead: Option<Bead>,
        window: &mut Window,
        cx: &mut Context<BeadboardApp>,
    ) -> Self {
        let title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Issue title…")
                .default_value(draft.title.clone())
        });
        let description_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Describe the problem, context, or goal (Markdown supported)…")
                .default_value(draft.description.clone())
                .soft_wrap(true)
                .auto_grow(5, 12)
        });
        let design_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Architecture notes, API sketch, trade-offs…")
                .default_value(draft.design.clone())
                .soft_wrap(true)
                .auto_grow(5, 12)
        });
        let acceptance_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("- [ ] Criterion 1\n- [ ] Criterion 2")
                .default_value(draft.acceptance_criteria.clone())
                .soft_wrap(true)
                .auto_grow(5, 12)
        });
        let notes_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Additional context, links, or follow-up notes…")
                .default_value(draft.notes.clone())
                .soft_wrap(true)
                .auto_grow(5, 12)
        });
        let assignee_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. alice")
                .default_value(draft.assignee.clone())
        });
        let labels_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ui, backend, p0-fix")
                .default_value(draft.labels_raw.clone())
        });
        let deps_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("blocks:id, id2")
                .default_value(draft.deps_raw.clone())
        });

        let mut subscriptions = Vec::new();
        for input in [&title_input, &assignee_input, &labels_input, &deps_input] {
            subscriptions.push(
                cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                    InputEvent::Focus => {
                        this.text_input_focused = true;
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        this.sync_text_input_focused(window, cx);
                        cx.notify();
                    }
                    InputEvent::Change => {
                        if let Some(ref mut modal) = this.create_edit_modal {
                            modal.error = None;
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { secondary, .. } => {
                        if *secondary {
                            this.submit_create_edit_modal(window, cx);
                        }
                    }
                }),
            );
        }

        for textarea in [
            &description_input,
            &design_input,
            &acceptance_input,
            &notes_input,
        ] {
            subscriptions.push(
                cx.subscribe_in(textarea, window, |this, _, event, window, cx| match event {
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
                            this.submit_create_edit_modal(window, cx);
                        }
                    }
                }),
            );
        }

        // Auto-focus the title input immediately on open.
        title_input.update(cx, |state, cx| state.focus(window, cx));

        Self {
            mode,
            draft,
            active_tab: DescriptionTab::Description,
            show_parent_picker: false,
            submitting: false,
            error: None,
            original_bead,
            title_input,
            description_input,
            design_input,
            acceptance_input,
            notes_input,
            assignee_input,
            labels_input,
            deps_input,
            _subscriptions: subscriptions,
        }
    }

    /// Snapshot all current `InputState` / `TextareaState` values into a [`CreateDraft`].
    pub fn snapshot_draft(&self, cx: &App) -> CreateDraft {
        let mut draft = self.draft.clone();
        draft.title = self.title_input.read(cx).value().to_string();
        draft.description = self.description_input.read(cx).value().to_string();
        draft.design = self.design_input.read(cx).value().to_string();
        draft.acceptance_criteria = self.acceptance_input.read(cx).value().to_string();
        draft.notes = self.notes_input.read(cx).value().to_string();
        draft.assignee = self.assignee_input.read(cx).value().to_string();
        draft.labels_raw = self.labels_input.read(cx).value().to_string();
        draft.deps_raw = self.deps_input.read(cx).value().to_string();
        draft
    }

    /// Returns `true` when the form contains unsaved edits.
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.snapshot_draft(cx).is_dirty()
    }

    /// Returns `true` when any text field inside this modal currently holds focus.
    pub fn has_focused_input(&self, window: &Window, cx: &App) -> bool {
        self.title_input.focus_handle(cx).is_focused(window)
            || self.description_input.focus_handle(cx).is_focused(window)
            || self.design_input.focus_handle(cx).is_focused(window)
            || self.acceptance_input.focus_handle(cx).is_focused(window)
            || self.notes_input.focus_handle(cx).is_focused(window)
            || self.assignee_input.focus_handle(cx).is_focused(window)
            || self.labels_input.focus_handle(cx).is_focused(window)
            || self.deps_input.focus_handle(cx).is_focused(window)
    }

    /// Focus the modal's title input.
    pub fn focus_title(&self, window: &mut Window, cx: &mut App) {
        self.title_input.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    }

    /// Returns `true` if a given Markdown tab currently has non-empty content.
    fn tab_has_content(&self, tab: DescriptionTab, cx: &App) -> bool {
        let val = match tab {
            DescriptionTab::Description => self.description_input.read(cx).value(),
            DescriptionTab::Design => self.design_input.read(cx).value(),
            DescriptionTab::AcceptanceCriteria => self.acceptance_input.read(cx).value(),
            DescriptionTab::Notes => self.notes_input.read(cx).value(),
        };
        !val.trim().is_empty()
    }
}

/// Render the centered Create / Edit Issue modal sheet.
pub fn render_create_edit_modal(
    app: &BeadboardApp,
    modal: &CreateEditModalState,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let is_create = matches!(modal.mode, CreateEditMode::Create);
    let modal_title: SharedString = match &modal.mode {
        CreateEditMode::Create => "New Issue".into(),
        CreateEditMode::Edit(key) => format!("Edit {}", key.id).into(),
    };
    let submit_label: SharedString = match &modal.mode {
        CreateEditMode::Create => "Create Issue".into(),
        CreateEditMode::Edit(_) => "Save Changes".into(),
    };
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

    let target_project_id = modal.draft.target_project_id.clone();
    let enabled_projects: Vec<_> = app
        .config
        .projects
        .iter()
        .filter(|p| p.enabled)
        .cloned()
        .collect();

    // Collect built-in + project-defined custom issue types.
    let mut issue_types: Vec<String> = BUILTIN_ISSUE_TYPES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if let Some(snapshot) = app.store.project(&target_project_id) {
        for custom in &snapshot.types {
            let trimmed = custom.trim();
            if !trimmed.is_empty()
                && !issue_types
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(trimmed))
            {
                issue_types.push(trimmed.to_owned());
            }
        }
    }

    // Collect open epics in the target project for the Parent Epic picker.
    let mut open_epics: Vec<(String, String)> = app
        .store
        .project(&target_project_id)
        .map(|snap| {
            let mut list: Vec<(String, String)> = snap
                .beads
                .values()
                .filter(|b| {
                    b.issue_type
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("epic"))
                        && !b.status.eq_ignore_ascii_case("closed")
                        && !b.status.eq_ignore_ascii_case("tombstone")
                })
                .filter(|b| match &modal.mode {
                    CreateEditMode::Create => true,
                    CreateEditMode::Edit(k) => k.id != b.id,
                })
                .map(|b| (b.id.clone(), b.title.clone()))
                .collect();
            list.sort_by(|a, b| a.0.cmp(&b.0));
            list
        })
        .unwrap_or_default();
    open_epics.truncate(40);

    let selected_parent_label = modal
        .draft
        .parent_epic
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(|pid| {
            open_epics
                .iter()
                .find(|(id, _)| id == pid)
                .map(|(id, title)| format!("{id} · {}", truncate_chars(title, 26)))
                .unwrap_or_else(|| pid.to_owned())
        })
        .unwrap_or_else(|| "None".to_owned());

    let active_textarea = match modal.active_tab {
        DescriptionTab::Description => modal.description_input.clone(),
        DescriptionTab::Design => modal.design_input.clone(),
        DescriptionTab::AcceptanceCriteria => modal.acceptance_input.clone(),
        DescriptionTab::Notes => modal.notes_input.clone(),
    };

    let tab_states: Vec<(DescriptionTab, bool)> = DescriptionTab::ALL
        .iter()
        .copied()
        .map(|tab| (tab, modal.tab_has_content(tab, cx)))
        .collect();

    let show_discard = is_create && (modal.is_dirty(cx) || app.saved_create_draft.is_some());
    let active_type = modal.draft.issue_type.clone();
    let active_priority = modal.draft.priority;
    let start_in_backlog = modal.draft.start_in_backlog;
    let active_tab = modal.active_tab;
    let show_parent_picker = modal.show_parent_picker;
    let submitting = modal.submitting;
    let error_msg = modal.error.clone();
    let current_parent = modal.draft.parent_epic.clone();

    let title_input = modal.title_input.clone();
    let assignee_input = modal.assignee_input.clone();
    let labels_input = modal.labels_input.clone();
    let deps_input = modal.deps_input.clone();

    let is_modal_edit_target_name = app
        .config
        .project_by_id(&target_project_id)
        .map(|p| (p.name.clone(), palette.project_color(p.color).0));

    div()
        .id("create-edit-modal-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .bg(palette.bg_canvas.alpha(0.72))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_create_edit_modal(false, window, cx);
            }),
        )
        .capture_key_down(
            cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                let cmd_or_ctrl =
                    event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
                if key == "escape" {
                    cx.stop_propagation();
                    this.close_create_edit_modal(false, window, cx);
                } else if cmd_or_ctrl && key == "enter" {
                    cx.stop_propagation();
                    this.submit_create_edit_modal(window, cx);
                }
            }),
        )
        .child(
            div()
                .id("create-edit-modal-card")
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(740.))
                .max_h(px(680.))
                .overflow_hidden()
                .rounded(px(10.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_strong)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                // Header
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .gap_3()
                        .px_4()
                        .py_2p5()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child(modal_title),
                                )
                                // Target project badge (Edit mode)
                                .when(!is_create, |this| {
                                    this.when_some(
                                        is_modal_edit_target_name,
                                        |this, (name, dot)| {
                                            this.child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .h(px(20.))
                                                    .px_2()
                                                    .rounded_full()
                                                    .bg(palette.bg_sidebar)
                                                    .border_1()
                                                    .border_color(palette.border_subtle)
                                                    .text_size(px(11.))
                                                    .text_color(palette.text_secondary)
                                                    .child(
                                                        div().size(px(6.)).rounded_full().bg(dot),
                                                    )
                                                    .child(name),
                                            )
                                        },
                                    )
                                }),
                        )
                        .child(
                            Button::new("create-edit-close")
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::Close)
                                .tooltip("Close (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_create_edit_modal(false, window, cx);
                                })),
                        ),
                )
                // Scrollable body
                .child(
                    div()
                        .id("create-edit-modal-body")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_4()
                        .py_3p5()
                        .gap_3p5()
                        // Target Project Picker (Create mode)
                        .when(is_create && !enabled_projects.is_empty(), |this| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(section_label("PROJECT", palette))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1p5()
                                            .children(
                                                enabled_projects.into_iter().enumerate().map(
                                                    |(idx, project)| {
                                                        let selected =
                                                            project.id == target_project_id;
                                                        let (dot, tint) =
                                                            palette.project_color(project.color);
                                                        let proj_id = project.id.clone();

                                                        div()
                                                            .id(("modal-project-pill", idx))
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .h(px(24.))
                                                            .px_2()
                                                            .rounded(px(6.))
                                                            .cursor_pointer()
                                                            .border_1()
                                                            .bg(if selected {
                                                                tint
                                                            } else {
                                                                palette.bg_sidebar
                                                            })
                                                            .border_color(if selected {
                                                                dot.alpha(0.65)
                                                            } else {
                                                                palette.border_subtle
                                                            })
                                                            .text_size(px(11.))
                                                            .font_weight(if selected {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(if selected {
                                                                palette.text_primary
                                                            } else {
                                                                palette.text_secondary
                                                            })
                                                            .hover(|s| {
                                                                if selected {
                                                                    s
                                                                } else {
                                                                    s.bg(palette.bg_surface_hover)
                                                                }
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if let Some(ref mut modal) =
                                                                        this.create_edit_modal
                                                                        && modal
                                                                            .draft
                                                                            .target_project_id
                                                                            != proj_id
                                                                    {
                                                                        modal
                                                                            .draft
                                                                            .target_project_id =
                                                                            proj_id.clone();
                                                                        modal.draft.parent_epic =
                                                                            None;
                                                                        modal.show_parent_picker =
                                                                            false;
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(dot),
                                                            )
                                                            .child(project.name)
                                                    },
                                                ),
                                            ),
                                    ),
                            )
                        })
                        // Title input
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(section_label("TITLE", palette))
                                .child(Input::new(&title_input)),
                        )
                        // Inline pills: Type, Priority, Backlog
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_start()
                                .gap_4()
                                // Type picker
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(section_label("TYPE", palette))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1()
                                                .children(issue_types.into_iter().enumerate().map(
                                                    |(idx, t)| {
                                                        let selected =
                                                            active_type.eq_ignore_ascii_case(&t);
                                                        let label = format_type_label(&t);
                                                        let val = t;
                                                        div()
                                                            .id(("modal-type-pill", idx))
                                                            .flex()
                                                            .items_center()
                                                            .h(px(23.))
                                                            .px_2()
                                                            .rounded(px(5.))
                                                            .cursor_pointer()
                                                            .border_1()
                                                            .bg(if selected {
                                                                palette.bg_selected
                                                            } else {
                                                                palette.bg_sidebar
                                                            })
                                                            .border_color(if selected {
                                                                palette.accent_primary
                                                            } else {
                                                                palette.border_subtle
                                                            })
                                                            .text_size(px(11.))
                                                            .font_weight(if selected {
                                                                FontWeight::MEDIUM
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(if selected {
                                                                palette.accent_primary
                                                            } else {
                                                                palette.text_secondary
                                                            })
                                                            .hover(|s| {
                                                                if selected {
                                                                    s
                                                                } else {
                                                                    s.bg(palette.bg_surface_hover)
                                                                }
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if let Some(ref mut modal) =
                                                                        this.create_edit_modal
                                                                    {
                                                                        modal.draft.issue_type =
                                                                            val.clone();
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            ))
                                                            .child(label)
                                                    },
                                                )),
                                        ),
                                )
                                // Priority picker
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(section_label("PRIORITY", palette))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1()
                                                .children((0u8..=4).map(|p| {
                                                    let selected = active_priority == p;
                                                    let ps = palette.priority_style(p, false);
                                                    div()
                                                        .id(("modal-priority-pill", p as usize))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .h(px(23.))
                                                        .px_2()
                                                        .rounded(px(5.))
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .bg(if selected {
                                                            ps.bg
                                                        } else {
                                                            palette.bg_sidebar
                                                        })
                                                        .border_color(if selected {
                                                            if p == 4 {
                                                                palette.border_strong
                                                            } else {
                                                                ps.border
                                                            }
                                                        } else {
                                                            palette.border_subtle
                                                        })
                                                        .text_size(px(11.))
                                                        .font_weight(if selected {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if selected {
                                                            ps.text
                                                        } else {
                                                            palette.text_secondary
                                                        })
                                                        .hover(|s| {
                                                            if selected {
                                                                s
                                                            } else {
                                                                s.bg(palette.bg_surface_hover)
                                                            }
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if let Some(ref mut modal) =
                                                                    this.create_edit_modal
                                                                {
                                                                    modal.draft.priority = p;
                                                                    cx.notify();
                                                                }
                                                            },
                                                        ))
                                                        .child(ps.label)
                                                })),
                                        ),
                                )
                                // Start in Backlog toggle
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(section_label("QUEUE", palette))
                                        .child({
                                            let frozen = palette
                                                .status_style("deferred", None, false, false);
                                            div()
                                                .id("modal-backlog-toggle")
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1p5()
                                                .h(px(23.))
                                                .px_2()
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .border_1()
                                                .bg(if start_in_backlog {
                                                    frozen.pill_bg
                                                } else {
                                                    palette.bg_sidebar
                                                })
                                                .border_color(if start_in_backlog {
                                                    frozen.pill_border
                                                } else {
                                                    palette.border_subtle
                                                })
                                                .text_size(px(11.))
                                                .text_color(if start_in_backlog {
                                                    frozen.pill_text
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .hover(|s| {
                                                    if start_in_backlog {
                                                        s
                                                    } else {
                                                        s.bg(palette.bg_surface_hover)
                                                    }
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ref mut modal) =
                                                        this.create_edit_modal
                                                    {
                                                        modal.draft.start_in_backlog =
                                                            !modal.draft.start_in_backlog;
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(if start_in_backlog { "◌" } else { "○" })
                                                .child("Start in Backlog")
                                        }),
                                ),
                        )
                        // Parent Epic picker
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(section_label("PARENT EPIC", palette))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .id("modal-parent-picker-toggle")
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_1p5()
                                                .h(px(26.))
                                                .px_2p5()
                                                .rounded(px(6.))
                                                .cursor_pointer()
                                                .bg(palette.bg_sidebar)
                                                .border_1()
                                                .border_color(if show_parent_picker {
                                                    palette.accent_primary
                                                } else {
                                                    palette.border_subtle
                                                })
                                                .text_xs()
                                                .text_color(if current_parent.is_some() {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_muted
                                                })
                                                .hover(|s| s.bg(palette.bg_surface_hover))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ref mut modal) =
                                                        this.create_edit_modal
                                                    {
                                                        modal.show_parent_picker =
                                                            !modal.show_parent_picker;
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(selected_parent_label)
                                                .child(
                                                    div()
                                                        .text_size(px(10.))
                                                        .text_color(palette.text_muted)
                                                        .child("▾"),
                                                ),
                                        )
                                        .when(current_parent.is_some(), |this| {
                                            this.child(
                                                Button::new("modal-clear-parent")
                                                    .ghost()
                                                    .xsmall()
                                                    .compact()
                                                    .label("Clear")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        if let Some(ref mut modal) =
                                                            this.create_edit_modal
                                                        {
                                                            modal.draft.parent_epic = None;
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                        }),
                                )
                                .when(show_parent_picker, |this| {
                                    this.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .gap_1()
                                            .p_2()
                                            .rounded(px(6.))
                                            .bg(palette.bg_sidebar)
                                            .border_1()
                                            .border_color(palette.border_subtle)
                                            .when(open_epics.is_empty(), |this| {
                                                this.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(palette.text_muted)
                                                        .child("No open epics in this project."),
                                                )
                                            })
                                            .when(!open_epics.is_empty(), |this| {
                                                this.child(
                                                    div()
                                                        .id("modal-parent-none")
                                                        .h(px(22.))
                                                        .px_2()
                                                        .flex()
                                                        .items_center()
                                                        .rounded(px(4.))
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .bg(if current_parent.is_none() {
                                                            palette.bg_selected
                                                        } else {
                                                            palette.bg_surface
                                                        })
                                                        .border_color(if current_parent.is_none() {
                                                            palette.accent_primary
                                                        } else {
                                                            palette.border_subtle
                                                        })
                                                        .text_size(px(11.))
                                                        .text_color(palette.text_secondary)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            if let Some(ref mut modal) =
                                                                this.create_edit_modal
                                                            {
                                                                modal.draft.parent_epic = None;
                                                                modal.show_parent_picker = false;
                                                                cx.notify();
                                                            }
                                                        }))
                                                        .child("None"),
                                                )
                                            })
                                            .children(open_epics.iter().enumerate().map(
                                                |(idx, (epic_id, epic_title))| {
                                                    let selected = current_parent.as_deref()
                                                        == Some(epic_id.as_str());
                                                    let chosen_id = epic_id.clone();
                                                    div()
                                                        .id(("modal-parent-epic-chip", idx))
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap_1()
                                                        .h(px(22.))
                                                        .px_2()
                                                        .rounded(px(4.))
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .bg(if selected {
                                                            palette.bg_selected
                                                        } else {
                                                            palette.bg_surface
                                                        })
                                                        .border_color(if selected {
                                                            palette.accent_primary
                                                        } else {
                                                            palette.border_subtle
                                                        })
                                                        .text_size(px(11.))
                                                        .text_color(if selected {
                                                            palette.accent_primary
                                                        } else {
                                                            palette.text_primary
                                                        })
                                                        .hover(|s| s.bg(palette.bg_surface_hover))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if let Some(ref mut modal) =
                                                                    this.create_edit_modal
                                                                {
                                                                    modal.draft.parent_epic =
                                                                        Some(chosen_id.clone());
                                                                    modal.show_parent_picker =
                                                                        false;
                                                                    cx.notify();
                                                                }
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .font_family(mono_font.clone())
                                                                .text_color(palette.text_muted)
                                                                .child(epic_id.clone()),
                                                        )
                                                        .child(truncate_chars(epic_title, 22))
                                                },
                                            )),
                                    )
                                }),
                        )
                        // Metadata inputs row: Assignee, Labels, Dependencies
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(section_label("ASSIGNEE", palette))
                                        .child(Input::new(&assignee_input).small()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(section_label("LABELS", palette))
                                        .child(Input::new(&labels_input).small()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(section_label("DEPENDENCIES", palette))
                                        .child(Input::new(&deps_input).small()),
                                ),
                        )
                        // Tabbed Markdown sections
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .border_b_1()
                                        .border_color(palette.border_subtle)
                                        .children(tab_states.into_iter().map(
                                            |(tab, has_content)| {
                                                let selected = tab == active_tab;
                                                div()
                                                    .id(("modal-desc-tab", tab as usize))
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .px_2p5()
                                                    .py_1p5()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .font_weight(if selected {
                                                        FontWeight::MEDIUM
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if selected {
                                                        palette.text_primary
                                                    } else {
                                                        palette.text_secondary
                                                    })
                                                    .border_b_2()
                                                    .border_color(if selected {
                                                        palette.accent_primary
                                                    } else {
                                                        Hsla::transparent_black()
                                                    })
                                                    .hover(|s| s.text_color(palette.text_primary))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let Some(ref mut modal) =
                                                            this.create_edit_modal
                                                        {
                                                            modal.active_tab = tab;
                                                            cx.notify();
                                                        }
                                                    }))
                                                    .child(tab.label())
                                                    .when(has_content, |this| {
                                                        this.child(
                                                            div()
                                                                .size(px(5.))
                                                                .rounded_full()
                                                                .bg(palette.accent_primary),
                                                        )
                                                    })
                                            },
                                        )),
                                )
                                .child(Textarea::new(&active_textarea).h(px(140.))),
                        )
                        // Inline error banner
                        .when_some(error_msg, |this, err| {
                            let err_style = palette.status_style("needs_you", None, false, true);
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .rounded(px(6.))
                                    .bg(err_style.pill_bg)
                                    .border_1()
                                    .border_color(palette.error_accent.alpha(0.35))
                                    .text_xs()
                                    .text_color(err_style.pill_text)
                                    .child("⚠")
                                    .child(err),
                            )
                        }),
                )
                // Footer
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .gap_2()
                        .px_4()
                        .py_2p5()
                        .bg(palette.bg_sidebar)
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(if is_create {
                                            "Esc saves draft · ⌘Enter submits"
                                        } else {
                                            "Esc cancels · ⌘Enter saves"
                                        }),
                                )
                                .when(show_discard, |this| {
                                    this.child(
                                        Button::new("create-edit-discard")
                                            .ghost()
                                            .xsmall()
                                            .compact()
                                            .label("Discard draft")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.close_create_edit_modal(true, window, cx);
                                            })),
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
                                    Button::new("create-edit-cancel")
                                        .outline()
                                        .small()
                                        .label("Cancel")
                                        .disabled(submitting)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_create_edit_modal(false, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("create-edit-submit")
                                        .primary()
                                        .small()
                                        .label(submit_label)
                                        .loading(submitting)
                                        .disabled(submitting)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_create_edit_modal(window, cx);
                                        })),
                                ),
                        ),
                ),
        )
}

fn section_label(label: &'static str, palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_muted)
        .child(label)
}

fn non_empty_trimmed(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn parse_comma_list(raw: &str, reject_leading_dash: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if reject_leading_dash && trimmed.starts_with('-') {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn split_dep_spec(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim();
    for prefix in [
        "blocks:",
        "blocked-by:",
        "related-to:",
        "related:",
        "replies-to:",
        "parent-child:",
        "discovered-from:",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let dep_type = prefix.trim_end_matches(':').to_owned();
            return (Some(dep_type), rest.trim().to_owned());
        }
    }
    (None, trimmed.to_owned())
}

fn format_type_label(raw: &str) -> String {
    let mut chars = raw.trim().chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.extend(first.to_uppercase());
    out.push_str(chars.as_str());
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_draft_is_dirty_detects_all_meaningful_changes() {
        let base = CreateDraft::new("proj-a");
        assert!(!base.is_dirty());

        let mut d = base.clone();
        d.title = "   ".into();
        assert!(!d.is_dirty());

        d.title = "Fix login bug".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.priority = 0;
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.issue_type = "bug".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.start_in_backlog = true;
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.parent_epic = Some("bb-1".into());
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.labels_raw = "ui".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.deps_raw = "blocks:bb-2".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.description = "details".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.design = "arch".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.acceptance_criteria = "- [ ] pass".into();
        assert!(d.is_dirty());

        let mut d = base.clone();
        d.notes = "note".into();
        assert!(d.is_dirty());

        let mut d = base;
        d.assignee = "alice".into();
        assert!(d.is_dirty());
    }

    #[test]
    fn create_draft_to_create_input_parses_labels_deps_priority_and_backlog() {
        let draft = CreateDraft {
            target_project_id: "bb".into(),
            title: "  Wire Command Palette  ".into(),
            issue_type: "feature".into(),
            priority: 1,
            parent_epic: Some("  bb-iwo  ".into()),
            assignee: "  andrii ".into(),
            labels_raw: " ui , modal, ui, , keyboard ".into(),
            deps_raw: "blocks:bb-1, bb-2, -bad-flag, bb-2, related:bb-3".into(),
            start_in_backlog: true,
            description: "  Main desc  ".into(),
            design: "".into(),
            acceptance_criteria: "  - [ ] works ".into(),
            notes: "   ".into(),
        };

        let input = draft.to_create_input();
        assert_eq!(input.title, "Wire Command Palette");
        assert_eq!(input.issue_type.as_deref(), Some("feature"));
        assert_eq!(input.priority, Some(1));
        assert_eq!(input.parent.as_deref(), Some("bb-iwo"));
        assert_eq!(input.assignee.as_deref(), Some("andrii"));
        assert_eq!(input.status.as_deref(), Some("deferred"));
        assert_eq!(input.description.as_deref(), Some("Main desc"));
        assert_eq!(input.design, None);
        assert_eq!(input.acceptance_criteria.as_deref(), Some("- [ ] works"));
        assert_eq!(input.notes, None);
        assert_eq!(input.labels, vec!["ui", "modal", "keyboard"]);
        assert_eq!(input.deps, vec!["blocks:bb-1", "bb-2", "related:bb-3"]);
    }

    #[test]
    fn create_draft_without_backlog_omits_status_and_clamps_priority() {
        let mut draft = CreateDraft::new("bb");
        draft.title = "Quick task".into();
        draft.priority = 9;
        draft.start_in_backlog = false;

        let input = draft.to_create_input();
        assert_eq!(input.priority, Some(4));
        assert_eq!(input.status, None);
        assert!(input.labels.is_empty());
        assert!(input.deps.is_empty());
    }

    #[test]
    fn create_draft_to_update_input_diffs_changed_fields_and_labels() {
        let original = Bead {
            id: "bb-10".into(),
            title: "Original".into(),
            status: "open".into(),
            priority: 2,
            issue_type: Some("task".into()),
            labels: vec!["old".into(), "keep".into()],
            description: Some("Old desc".into()),
            ..Default::default()
        };

        let mut draft = CreateDraft::from_bead("bb", &original);
        draft.title = "Updated".into();
        draft.priority = 0;
        draft.labels_raw = "keep, new-one".into();
        draft.start_in_backlog = true;

        let update = draft.to_update_input(&original);
        assert_eq!(update.title.as_deref(), Some("Updated"));
        assert_eq!(update.priority, Some(0));
        assert_eq!(update.status.as_deref(), Some("deferred"));
        assert_eq!(update.add_labels, vec!["new-one"]);
        assert_eq!(update.remove_labels, vec!["old"]);
        assert_eq!(update.description, None);
        assert_eq!(update.issue_type, None);
    }
}
