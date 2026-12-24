//! Central UI state types, keyboard command classification, and layered Escape handling.

use crate::beads::types::BeadKey;
use crate::config::DefaultView;

gpui_kit::actions!(
    beadboard,
    [
        ToggleSidebar,
        ToggleInspector,
        RefreshAll,
        InspectorBack,
        InspectorForward,
        OpenCommandPalette,
        ViewTree,
        ViewBoard,
        ViewFocus,
        ViewGraph,
        ViewEpics,
        ViewKnowledge,
        Escape,
    ]
);

/// Primary workspace views selectable via `1`–`6` or the top segmented switcher.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveView {
    #[default]
    Tree,
    Board,
    Focus,
    Graph,
    Epics,
    Knowledge,
}

impl ActiveView {
    pub const ALL: [ActiveView; 6] = [
        Self::Tree,
        Self::Board,
        Self::Focus,
        Self::Graph,
        Self::Epics,
        Self::Knowledge,
    ];

    /// Short display label shown in the top segmented view switcher.
    pub fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Board => "Board",
            Self::Focus => "Focus",
            Self::Graph => "Graph",
            Self::Epics => "Epics",
            Self::Knowledge => "Knowledge",
        }
    }

    /// Keyboard shortcut digit (`"1"`–`"6"`).
    pub fn shortcut_digit(self) -> &'static str {
        match self {
            Self::Tree => "1",
            Self::Board => "2",
            Self::Focus => "3",
            Self::Graph => "4",
            Self::Epics => "5",
            Self::Knowledge => "6",
        }
    }

    /// Parse a single digit key (`"1"`–`"6"`) into its corresponding view.
    pub fn from_shortcut_key(key: &str) -> Option<Self> {
        match key {
            "1" => Some(Self::Tree),
            "2" => Some(Self::Board),
            "3" => Some(Self::Focus),
            "4" => Some(Self::Graph),
            "5" => Some(Self::Epics),
            "6" => Some(Self::Knowledge),
            _ => None,
        }
    }
}

impl From<DefaultView> for ActiveView {
    fn from(value: DefaultView) -> Self {
        match value {
            DefaultView::Tree => Self::Tree,
            DefaultView::Board => Self::Board,
            DefaultView::Focus => Self::Focus,
            DefaultView::Graph => Self::Graph,
            DefaultView::Epics => Self::Epics,
            DefaultView::Knowledge => Self::Knowledge,
        }
    }
}

impl From<ActiveView> for DefaultView {
    fn from(value: ActiveView) -> Self {
        match value {
            ActiveView::Tree => Self::Tree,
            ActiveView::Board => Self::Board,
            ActiveView::Focus => Self::Focus,
            ActiveView::Graph => Self::Graph,
            ActiveView::Epics => Self::Epics,
            ActiveView::Knowledge => Self::Knowledge,
        }
    }
}

/// Which workspace pane currently owns keyboard focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActivePane {
    Sidebar,
    #[default]
    MainView,
    DetailInspector,
    Modal,
}

/// Semantic severity for non-blocking bottom-right toast notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Non-blocking toast notification displayed in the bottom-right corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastMessage {
    pub id: u64,
    pub level: ToastLevel,
    pub message: String,
    pub retry_action: Option<String>,
    pub undo_forget: bool,
}

/// Back/Forward navigation trail for the right Detail Inspector (`⌘[` / `⌘]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InspectorHistory {
    pub entries: Vec<BeadKey>,
    pub cursor: Option<usize>,
}

impl InspectorHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a newly selected bead onto the trail.
    ///
    /// - No-op if `key` matches the current entry.
    /// - Truncates any forward entries when navigating to a new bead after going back.
    pub fn push(&mut self, key: BeadKey) {
        if self.current() == Some(&key) {
            return;
        }
        if let Some(cursor) = self.cursor {
            self.entries.truncate(cursor + 1);
        } else {
            self.entries.clear();
        }
        self.entries.push(key);
        self.cursor = Some(self.entries.len() - 1);
    }

    /// Move one step backward and return the newly active bead, if possible.
    pub fn back(&mut self) -> Option<&BeadKey> {
        let cursor = self.cursor?;
        if cursor == 0 {
            return None;
        }
        self.cursor = Some(cursor - 1);
        self.entries.get(cursor - 1)
    }

    /// Move one step forward and return the newly active bead, if possible.
    pub fn forward(&mut self) -> Option<&BeadKey> {
        let cursor = self.cursor?;
        if cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor = Some(cursor + 1);
        self.entries.get(cursor + 1)
    }

    /// Returns `true` when stepping backward is available.
    pub fn can_back(&self) -> bool {
        self.cursor.is_some_and(|c| c > 0)
    }

    /// Returns `true` when stepping forward is available.
    pub fn can_forward(&self) -> bool {
        self.cursor.is_some_and(|c| c + 1 < self.entries.len())
    }

    /// Currently active entry at the history cursor.
    pub fn current(&self) -> Option<&BeadKey> {
        self.cursor.and_then(|c| self.entries.get(c))
    }

    /// Clear all history entries and reset the cursor.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.cursor = None;
    }
}

/// High-level keyboard commands dispatched by `BeadboardApp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCommand {
    ToggleSidebar,
    ToggleInspector,
    RefreshAll,
    InspectorBack,
    InspectorForward,
    OpenCommandPalette,
    SwitchView(ActiveView),
    FocusSearch,
    CreateIssue,
    EditMemory,
    MoveSelectionNext,
    MoveSelectionPrev,
    CollapseOrParent,
    ExpandNode,
    ToggleMultiSelect,
    FocusInspector,
    FindInDetails,
    OpenShortcutHelp,
    Escape,
}

/// Classify a keystroke into a [`KeyCommand`], strictly gating single-key shortcuts
/// when `text_input_focused` is `true` so typing never triggers navigation or view switches.
pub fn classify_key_command(
    key: &str,
    cmd_or_ctrl: bool,
    active_pane: ActivePane,
    text_input_focused: bool,
) -> Option<KeyCommand> {
    let lower = key.to_ascii_lowercase();

    if lower == "escape" || lower == "esc" {
        return Some(KeyCommand::Escape);
    }

    // Modifier shortcuts work globally even when a text input is focused.
    if cmd_or_ctrl {
        return match lower.as_str() {
            "b" => Some(KeyCommand::ToggleSidebar),
            "\\" | "backslash" => Some(KeyCommand::ToggleInspector),
            "r" => Some(KeyCommand::RefreshAll),
            "[" | "bracketleft" => Some(KeyCommand::InspectorBack),
            "]" | "bracketright" => Some(KeyCommand::InspectorForward),
            "k" => Some(KeyCommand::OpenCommandPalette),
            "f" => Some(KeyCommand::FindInDetails),
            "n" => Some(KeyCommand::CreateIssue),
            _ => None,
        };
    }

    // Single-key shortcuts MUST never fire while typing in a text input or inside a modal.
    if text_input_focused || active_pane == ActivePane::Modal {
        return None;
    }

    if let Some(view) = ActiveView::from_shortcut_key(lower.as_str()) {
        return Some(KeyCommand::SwitchView(view));
    }

    match lower.as_str() {
        "/" => Some(KeyCommand::FocusSearch),
        "n" => Some(KeyCommand::CreateIssue),
        "e" if active_pane == ActivePane::MainView => Some(KeyCommand::EditMemory),
        "?" => Some(KeyCommand::OpenShortcutHelp),
        "j" | "down" | "arrowdown" if active_pane == ActivePane::MainView => {
            Some(KeyCommand::MoveSelectionNext)
        }
        "k" | "up" | "arrowup" if active_pane == ActivePane::MainView => {
            Some(KeyCommand::MoveSelectionPrev)
        }
        "left" | "arrowleft" if active_pane == ActivePane::MainView => {
            Some(KeyCommand::CollapseOrParent)
        }
        "right" | "arrowright" if active_pane == ActivePane::MainView => {
            Some(KeyCommand::ExpandNode)
        }
        "space" | " " if active_pane == ActivePane::MainView => Some(KeyCommand::ToggleMultiSelect),
        "enter" if active_pane == ActivePane::MainView => Some(KeyCommand::FocusInspector),
        _ => None,
    }
}

/// Outcome produced by the layered `Esc` handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeOutcome {
    /// 1st layer: closed an active modal or popover.
    ClosedModalOrPopover,
    /// 2nd layer (a): cleared multi-select state.
    ClearedMultiSelect,
    /// 2nd layer (b): cleared active search query.
    ClearedSearch,
    /// 3rd layer: returned keyboard focus to `ActivePane::MainView`.
    ReturnedFocusToMainView,
    /// Nothing left to dismiss or unwind.
    NoOp,
}

/// Layered `Esc` state transition helper:
/// 1. Close modal/popover
/// 2. Clear multi-select or active search
/// 3. Return focus to `ActivePane::MainView`
pub fn handle_escape(
    active_pane: &mut ActivePane,
    has_open_modal_or_popover: bool,
    multi_selected_count: usize,
    has_active_search: bool,
) -> EscapeOutcome {
    if has_open_modal_or_popover || *active_pane == ActivePane::Modal {
        *active_pane = ActivePane::MainView;
        return EscapeOutcome::ClosedModalOrPopover;
    }

    if multi_selected_count > 0 {
        return EscapeOutcome::ClearedMultiSelect;
    }

    if has_active_search {
        return EscapeOutcome::ClearedSearch;
    }

    if *active_pane != ActivePane::MainView {
        *active_pane = ActivePane::MainView;
        return EscapeOutcome::ReturnedFocusToMainView;
    }

    EscapeOutcome::NoOp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(project: &str, id: &str) -> BeadKey {
        BeadKey::new(project, id)
    }

    #[test]
    fn active_view_labels_digits_and_default_view_round_trip() {
        assert_eq!(ActiveView::ALL.len(), 6);
        for (idx, view) in ActiveView::ALL.iter().copied().enumerate() {
            let expected_digit = (idx + 1).to_string();
            assert_eq!(view.shortcut_digit(), expected_digit);
            assert_eq!(ActiveView::from_shortcut_key(&expected_digit), Some(view));
            assert!(!view.label().is_empty());

            let default_view: DefaultView = view.into();
            assert_eq!(ActiveView::from(default_view), view);
        }
        assert_eq!(ActiveView::from_shortcut_key("0"), None);
        assert_eq!(ActiveView::from_shortcut_key("7"), None);
    }

    #[test]
    fn inspector_history_push_back_forward_and_truncation() {
        let mut history = InspectorHistory::new();
        assert_eq!(history.current(), None);
        assert!(!history.can_back());
        assert!(!history.can_forward());
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), None);

        let a = key("bb", "1");
        let b = key("bb", "2");
        let c = key("slam", "10");
        let d = key("slam", "11");

        history.push(a.clone());
        assert_eq!(history.current(), Some(&a));
        assert!(!history.can_back());
        assert!(!history.can_forward());

        // Duplicate consecutive push is ignored.
        history.push(a.clone());
        assert_eq!(history.entries.len(), 1);

        history.push(b.clone());
        history.push(c.clone());
        assert_eq!(history.entries.len(), 3);
        assert_eq!(history.current(), Some(&c));
        assert!(history.can_back());
        assert!(!history.can_forward());

        // Navigate back twice.
        assert_eq!(history.back(), Some(&b));
        assert!(history.can_back());
        assert!(history.can_forward());
        assert_eq!(history.back(), Some(&a));
        assert!(!history.can_back());
        assert!(history.can_forward());
        assert_eq!(history.back(), None);

        // Navigate forward once.
        assert_eq!(history.forward(), Some(&b));
        assert_eq!(history.current(), Some(&b));

        // Pushing a new entry truncates forward branch (`c`).
        history.push(d.clone());
        assert_eq!(history.entries, vec![a, b, d.clone()]);
        assert_eq!(history.current(), Some(&d));
        assert!(!history.can_forward());
        assert!(history.can_back());
    }

    #[test]
    fn layered_escape_transitions() {
        // Layer 1: modal/popover wins over everything else.
        let mut pane = ActivePane::Modal;
        assert_eq!(
            handle_escape(&mut pane, true, 3, true),
            EscapeOutcome::ClosedModalOrPopover
        );
        assert_eq!(pane, ActivePane::MainView);

        // Also closes if pane is Modal even when popover flag is false.
        let mut pane = ActivePane::Modal;
        assert_eq!(
            handle_escape(&mut pane, false, 2, true),
            EscapeOutcome::ClosedModalOrPopover
        );
        assert_eq!(pane, ActivePane::MainView);

        // Popover open while focused in DetailInspector.
        let mut pane = ActivePane::DetailInspector;
        assert_eq!(
            handle_escape(&mut pane, true, 1, true),
            EscapeOutcome::ClosedModalOrPopover
        );
        assert_eq!(pane, ActivePane::MainView);

        // Layer 2a: clears multi-select before search.
        let mut pane = ActivePane::MainView;
        assert_eq!(
            handle_escape(&mut pane, false, 2, true),
            EscapeOutcome::ClearedMultiSelect
        );
        assert_eq!(pane, ActivePane::MainView);

        // Layer 2b: clears active search before returning focus.
        let mut pane = ActivePane::Sidebar;
        assert_eq!(
            handle_escape(&mut pane, false, 0, true),
            EscapeOutcome::ClearedSearch
        );
        assert_eq!(pane, ActivePane::Sidebar);

        // Layer 3: returns focus to MainView.
        let mut pane = ActivePane::DetailInspector;
        assert_eq!(
            handle_escape(&mut pane, false, 0, false),
            EscapeOutcome::ReturnedFocusToMainView
        );
        assert_eq!(pane, ActivePane::MainView);

        // Nothing left -> NoOp.
        let mut pane = ActivePane::MainView;
        assert_eq!(
            handle_escape(&mut pane, false, 0, false),
            EscapeOutcome::NoOp
        );
        assert_eq!(pane, ActivePane::MainView);
    }

    #[test]
    fn single_key_shortcuts_are_gated_when_text_input_focused() {
        for single_key in [
            "1", "2", "3", "4", "5", "6", "j", "k", "n", "e", "/", "?", " ", "enter",
        ] {
            assert_eq!(
                classify_key_command(single_key, false, ActivePane::MainView, true),
                None,
                "single-key shortcut {single_key:?} must not fire while typing"
            );
            assert_eq!(
                classify_key_command(single_key, false, ActivePane::Modal, false),
                None,
                "single-key shortcut {single_key:?} must not fire inside modal"
            );
        }

        // Single-key shortcuts fire when NOT typing in MainView.
        assert_eq!(
            classify_key_command("1", false, ActivePane::MainView, false),
            Some(KeyCommand::SwitchView(ActiveView::Tree))
        );
        assert_eq!(
            classify_key_command("5", false, ActivePane::MainView, false),
            Some(KeyCommand::SwitchView(ActiveView::Epics))
        );
        assert_eq!(
            classify_key_command("6", false, ActivePane::MainView, false),
            Some(KeyCommand::SwitchView(ActiveView::Knowledge))
        );
        assert_eq!(
            classify_key_command("j", false, ActivePane::MainView, false),
            Some(KeyCommand::MoveSelectionNext)
        );
        assert_eq!(
            classify_key_command("k", false, ActivePane::MainView, false),
            Some(KeyCommand::MoveSelectionPrev)
        );
        assert_eq!(
            classify_key_command("n", false, ActivePane::MainView, false),
            Some(KeyCommand::CreateIssue)
        );
        assert_eq!(
            classify_key_command("e", false, ActivePane::MainView, false),
            Some(KeyCommand::EditMemory)
        );
        assert_eq!(
            classify_key_command("e", false, ActivePane::DetailInspector, false),
            None
        );
        assert_eq!(
            classify_key_command("/", false, ActivePane::MainView, false),
            Some(KeyCommand::FocusSearch)
        );

        // List-navigation keys do not steal arrows/j/k when focused in Sidebar or DetailInspector.
        assert_eq!(
            classify_key_command("j", false, ActivePane::DetailInspector, false),
            None
        );
        assert_eq!(
            classify_key_command("k", false, ActivePane::Sidebar, false),
            None
        );

        // Escape and modifier shortcuts always work even while typing.
        assert_eq!(
            classify_key_command("escape", false, ActivePane::MainView, true),
            Some(KeyCommand::Escape)
        );
        assert_eq!(
            classify_key_command("b", true, ActivePane::MainView, true),
            Some(KeyCommand::ToggleSidebar)
        );
        assert_eq!(
            classify_key_command("\\", true, ActivePane::MainView, true),
            Some(KeyCommand::ToggleInspector)
        );
        assert_eq!(
            classify_key_command("r", true, ActivePane::MainView, true),
            Some(KeyCommand::RefreshAll)
        );
        assert_eq!(
            classify_key_command("[", true, ActivePane::DetailInspector, true),
            Some(KeyCommand::InspectorBack)
        );
        assert_eq!(
            classify_key_command("]", true, ActivePane::DetailInspector, true),
            Some(KeyCommand::InspectorForward)
        );
        assert_eq!(
            classify_key_command("left", false, ActivePane::MainView, false),
            Some(KeyCommand::CollapseOrParent)
        );
        assert_eq!(
            classify_key_command("right", false, ActivePane::MainView, false),
            Some(KeyCommand::ExpandNode)
        );
        assert_eq!(
            classify_key_command("left", false, ActivePane::MainView, true),
            None
        );
        assert_eq!(
            classify_key_command("right", false, ActivePane::MainView, true),
            None
        );
        assert_eq!(
            classify_key_command("k", true, ActivePane::MainView, true),
            Some(KeyCommand::OpenCommandPalette)
        );
        assert_eq!(
            classify_key_command("f", true, ActivePane::MainView, true),
            Some(KeyCommand::FindInDetails)
        );
    }
}
