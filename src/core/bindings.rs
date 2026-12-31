use crate::core::action::{Action, Align, Case, FoldOp, InsertPos, NodeOp};
use crate::core::diagnostic::DiagJump;
use crate::core::key::{Key, KeyCode};
use crate::core::keymap::{Binding, CharAction, Keymap};
use crate::core::keyparse::parse_keys;
use crate::core::layout::{Axis, Direction};
use crate::core::mode::Mode;
use crate::core::motion::{FindKind, Motion};
use crate::core::prompt::{PromptKind, RegexOp};
use crate::core::shell::ShellOp;
use crate::core::typed;
use crate::lsp::GotoKind;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Applies to Normal and Extend.
    Normal,
    Extend,
    Insert,
    /// Normal and Extend keys in explorer buffers, tried before the
    /// session's.
    Explorer,
    /// Normal and Extend keys in terminal buffers, tried before the
    /// session's.
    Terminal,
}

/// One key override: `None` removes the binding.
pub type KeyEntry = (Scope, Vec<Key>, Option<Binding>);

/// Config table names in application order (`extend` after `normal`).
pub const SCOPES: [(&str, Scope); 5] = [
    ("normal", Scope::Normal),
    ("extend", Scope::Extend),
    ("insert", Scope::Insert),
    ("explorer", Scope::Explorer),
    ("terminal", Scope::Terminal),
];

impl Scope {
    pub fn from_name(name: &str) -> Option<Scope> {
        SCOPES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
    }
}

/// Whether `name` can name a custom action: a lowercase letter, then
/// lowercase letters, digits, `_`, `-` or `.` (a capitalised `:Name` is a
/// plugin command).
pub fn valid_action_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.'))
}

/// Checks a user binding against its scope's key rules. `name` names the
/// bound action in the error.
pub fn check_entry(
    scope: Scope,
    seq: &[Key],
    binding: Option<&Binding>,
    name: &str,
) -> Result<(), String> {
    if scope == Scope::Insert {
        if seq.len() > 1 {
            return Err("insert mode bindings must be a single key".to_string());
        }
        if let Some(Binding::Char(_)) = binding {
            return Err(format!("{name} can't be bound in insert mode"));
        }
    } else if let Some(k) = seq.first()
        && matches!(k.code, KeyCode::Char('1'..='9'))
        && !k.mods.ctrl
        && !k.mods.alt
    {
        return Err("digits 1-9 are counts in normal mode".to_string());
    }
    Ok(())
}

/// Every name `binding_by_name` resolves (besides `:` commands), with a
/// one-line description.
pub const ACTIONS: &[(&str, &str)] = &[
    ("move_char_left", "Move left one character"),
    ("move_char_right", "Move right one character"),
    ("move_line_down", "Move down one line"),
    ("move_line_up", "Move up one line"),
    (
        "move_display_line_down",
        "Move down one display row (wrapped lines)",
    ),
    (
        "move_display_line_up",
        "Move up one display row (wrapped lines)",
    ),
    ("move_next_word_start", "Move to the next word start"),
    ("move_prev_word_start", "Move to the previous word start"),
    ("move_next_word_end", "Move to the next word end"),
    ("move_next_long_word_start", "Move to the next WORD start"),
    (
        "move_prev_long_word_start",
        "Move to the previous WORD start",
    ),
    ("move_next_long_word_end", "Move to the next WORD end"),
    ("move_line_start", "Move to the line start"),
    ("move_line_end", "Move to the line end"),
    ("move_file_start", "Go to the first line"),
    ("move_file_end", "Go to the last line"),
    ("goto_line", "Go to line count, or the last line"),
    (
        "move_first_non_whitespace",
        "Move to the first non-blank character",
    ),
    ("find_to_forward", "Move to the next typed character"),
    ("find_till_forward", "Move till the next typed character"),
    ("find_to_backward", "Move to the previous typed character"),
    (
        "find_till_backward",
        "Move till the previous typed character",
    ),
    (
        "replace_char",
        "Replace each selected character with a typed one",
    ),
    ("select_register", "Select a register for the next command"),
    ("set_mark", "Save the selections in a typed mark"),
    ("goto_mark", "Restore the selections of a typed mark"),
    (
        "jump_alternate",
        "Jump to the alternate (previous) location",
    ),
    ("insert_before", "Insert before each selection"),
    ("insert_after", "Insert after each selection"),
    ("insert_line_start", "Insert at each line's first non-blank"),
    ("insert_line_end", "Insert at each line's end"),
    ("open_line_below", "Open a line after each selection"),
    ("open_line_above", "Open a line before each selection"),
    ("exit_insert", "Leave Insert mode"),
    ("insert_newline", "Insert a line break"),
    ("insert_tab", "Insert a tab or indent"),
    ("delete_backward", "Delete the character before the cursor"),
    ("delete_forward", "Delete the character after the cursor"),
    ("delete", "Delete the selections (yanking them)"),
    ("change", "Change the selections (yanking them)"),
    ("yank", "Yank the selections"),
    ("paste_after", "Paste after the selections"),
    ("paste_before", "Paste before the selections"),
    ("paste_clipboard", "Paste the system clipboard"),
    ("indent", "Indent the selected lines"),
    ("unindent", "Unindent the selected lines"),
    ("toggle_extend", "Toggle Extend mode"),
    ("select_line", "Select whole lines, extending by count"),
    ("select_all", "Select the whole buffer"),
    (
        "collapse_selection",
        "Collapse each selection to its cursor",
    ),
    ("flip_selection", "Swap each selection's anchor and cursor"),
    ("keep_primary", "Keep only the primary selection"),
    ("remove_primary", "Remove the primary selection"),
    (
        "copy_selection_below",
        "Copy the selection onto the next line",
    ),
    ("select_regex", "Select regex matches inside the selections"),
    ("split_selection", "Split the selections on a regex"),
    ("keep_selections", "Keep selections matching a regex"),
    ("remove_selections", "Remove selections matching a regex"),
    (
        "split_selection_on_newline",
        "Split the selections into lines",
    ),
    ("join_selections", "Join the selected lines"),
    ("switch_case", "Switch the case of the selections"),
    ("switch_to_lowercase", "Lowercase the selections"),
    ("switch_to_uppercase", "Uppercase the selections"),
    ("trim_selections", "Trim whitespace from the selections"),
    ("align_selections", "Align the selections in columns"),
    (
        "replace_with_yanked",
        "Replace the selections with yanked text",
    ),
    ("shell_pipe", "Pipe the selections through a shell command"),
    ("shell_pipe_to", "Pipe the selections to a shell command"),
    (
        "shell_insert_output",
        "Insert a shell command's output before the selections",
    ),
    (
        "shell_append_output",
        "Append a shell command's output after the selections",
    ),
    ("undo", "Undo"),
    ("redo", "Redo"),
    ("earlier", "Go back in undo history by time steps"),
    ("later", "Go forward in undo history by time steps"),
    ("search_forward", "Search forward"),
    ("search_backward", "Search backward"),
    ("search_next", "Select the next search match"),
    ("search_prev", "Select the previous search match"),
    ("search_selection", "Search for the primary selection"),
    ("clear_search_highlight", "Clear search highlighting"),
    ("freeze", "Freeze the selections so only the primary moves"),
    ("unfreeze", "Unfreeze the selections"),
    (
        "normal_escape",
        "Unfreeze the selections, else clear search highlighting",
    ),
    ("which_key", "Show the keys of the current prefix"),
    ("which_key_all", "Show every key of the current mode"),
    ("filter_items", "Filter the items of a list buffer"),
    ("explorer_open", "Open the explorer entry (file or folder)"),
    (
        "explorer_multibuffer",
        "Open the explorer entries in a multibuffer",
    ),
    ("explorer_parent", "Go to the explorer's parent directory"),
    (
        "explorer_toggle_hidden",
        "Toggle hidden files in the explorer",
    ),
    (
        "explorer_toggle_ignored",
        "Toggle ignored files in the explorer",
    ),
    (
        "explorer_toggle_regex",
        "Toggle regex filtering in the explorer",
    ),
    (
        "explorer_toggle_collapse",
        "Toggle collapsing single-folder chains in the explorer",
    ),
    ("explorer_toggle_preview", "Toggle the explorer's preview"),
    ("command_prompt", "Open the command prompt"),
    ("page_down", "Scroll down one page"),
    ("page_up", "Scroll up one page"),
    ("align_view_center", "Centre the cursor line in the view"),
    ("align_view_top", "Put the cursor line at the view's top"),
    (
        "align_view_bottom",
        "Put the cursor line at the view's bottom",
    ),
    ("scroll_down", "Scroll the view down"),
    ("scroll_up", "Scroll the view up"),
    ("fold_toggle", "Toggle the fold under the cursor"),
    ("fold_close", "Close the fold under the cursor"),
    ("fold_open", "Open the fold under the cursor"),
    (
        "fold_close_subtree",
        "Close the fold under the cursor and its children",
    ),
    (
        "fold_open_subtree",
        "Open the fold under the cursor and its children",
    ),
    ("fold_close_all", "Close every fold"),
    ("fold_open_all", "Open every fold"),
    (
        "expand_selection",
        "Expand the selections to the enclosing syntax node",
    ),
    (
        "shrink_selection",
        "Shrink the selections back, or to the first child node",
    ),
    ("select_next_sibling", "Select the next sibling syntax node"),
    (
        "select_prev_sibling",
        "Select the previous sibling syntax node",
    ),
    ("fold_more", "Close the deepest open fold level"),
    ("fold_less", "Open the shallowest closed fold level"),
    ("goto_window_top", "Go to the view's top line"),
    ("goto_window_center", "Go to the view's middle line"),
    ("goto_window_bottom", "Go to the view's bottom line"),
    (
        "extend_to_line_bounds",
        "Extend the selections to whole lines",
    ),
    (
        "shrink_to_line_bounds",
        "Shrink the selections to whole lines",
    ),
    ("increment", "Increment the number under each selection"),
    ("decrement", "Decrement the number under each selection"),
    ("save_selection", "Save the selections in the jumplist"),
    ("open_excerpt", "Open a multibuffer excerpt's source file"),
    ("goto_next_buffer", "Go to the next buffer"),
    ("goto_previous_buffer", "Go to the previous buffer"),
    (
        "rotate_selections_forward",
        "Make the next selection primary",
    ),
    (
        "rotate_selections_backward",
        "Make the previous selection primary",
    ),
    ("match_brackets", "Go to the matching bracket"),
    ("repeat_last_motion", "Repeat the last f/t motion"),
    ("goto_last_accessed_file", "Go to the last accessed file"),
    (
        "ensure_selections_forward",
        "Make every selection point forward",
    ),
    (
        "delete_selection_noyank",
        "Delete the selections without yanking",
    ),
    (
        "change_selection_noyank",
        "Change the selections without yanking",
    ),
    ("record_macro", "Record a macro"),
    ("replay_macro", "Replay a macro"),
    ("repeat_last_change", "Repeat the last change"),
    ("delete_word_backward", "Delete the word before the cursor"),
    ("delete_to_line_start", "Delete to the line start"),
    ("delete_to_line_end", "Delete to the line end"),
    ("scroll_half_page_down", "Scroll down half a page"),
    ("scroll_half_page_up", "Scroll up half a page"),
    ("split_vertical", "Split the pane side by side"),
    ("split_horizontal", "Split the pane top and bottom"),
    ("focus_left", "Focus the pane to the left"),
    ("focus_down", "Focus the pane below"),
    ("focus_up", "Focus the pane above"),
    ("focus_right", "Focus the pane to the right"),
    ("swap_left", "Swap with the pane to the left"),
    ("swap_down", "Swap with the pane below"),
    ("swap_up", "Swap with the pane above"),
    ("swap_right", "Swap with the pane to the right"),
    ("resize_wider", "Make the pane wider"),
    ("resize_narrower", "Make the pane narrower"),
    ("resize_taller", "Make the pane taller"),
    ("resize_shorter", "Make the pane shorter"),
    ("equalize_panes", "Make every pane the same size"),
    ("pin_buffer", "Pin or unpin the buffer's tab"),
    ("dismiss_toasts", "Dismiss the notifications"),
    (
        "goto_next_reference",
        "Go to the next reference of the symbol",
    ),
    ("toggle_signature", "Toggle the signature help popup"),
    (
        "goto_prev_reference",
        "Go to the previous reference of the symbol",
    ),
    ("move_tab_left", "Move the buffer's tab left"),
    ("move_tab_right", "Move the buffer's tab right"),
    ("zoom_pane", "Zoom or unzoom the pane"),
    ("close_pane", "Close the pane"),
    ("delete_buffer", "Delete the buffer"),
    (
        "delete_buffer_force",
        "Delete the buffer, discarding changes",
    ),
    ("close_window", "Close the window"),
    ("close_space", "Close the workspace"),
    ("rename_space", "Rename the workspace"),
    ("write", "Write the buffer"),
    ("write_no_format", "Write the buffer without formatting"),
    ("write_quit", "Write the buffer and close the pane"),
    ("write_all", "Write every modified buffer"),
    ("new_buffer", "Open a new scratch buffer"),
    ("detach", "Detach this client from the server"),
    ("reload_config", "Reload config.toml and init.lua"),
    ("goto_definition", "Go to the definition"),
    ("goto_declaration", "Go to the declaration"),
    ("goto_type_definition", "Go to the type definition"),
    ("goto_implementation", "Go to the implementation"),
    ("hover", "Show hover documentation"),
    ("inspect", "Show the highlight groups under the cursor"),
    ("inspect_tree", "Show the syntax tree under the cursor"),
    ("edit_query", "Edit the highlights query"),
    ("format", "Format the buffer"),
    ("format_selections", "Format the selections"),
    ("completion", "Open completion"),
    ("rename_symbol", "Rename the symbol"),
    ("code_action", "Show code actions"),
    ("select_references", "Select every reference of the symbol"),
    ("jump_backward", "Jump back in the jumplist"),
    ("goto_older_change", "Go to an older change (changelist)"),
    ("goto_newer_change", "Go to a newer change (changelist)"),
    ("jump_forward", "Jump forward in the jumplist"),
    ("goto_next_diagnostic", "Go to the next diagnostic"),
    ("goto_prev_diagnostic", "Go to the previous diagnostic"),
    ("goto_first_diagnostic", "Go to the first diagnostic"),
    ("goto_last_diagnostic", "Go to the last diagnostic"),
    ("open_terminal", "Open a terminal"),
    ("terminal_enter", "Send the command line to the terminal"),
    ("terminal_interrupt", "Interrupt the terminal's program"),
    ("terminal_prev_prompt", "Go to the previous shell prompt"),
    ("terminal_next_prompt", "Go to the next shell prompt"),
    ("terminal_prev_output", "Go to the previous command output"),
    ("terminal_next_output", "Go to the next command output"),
];

/// A short description of a binding for which-key: its action name, `+prefix`,
/// `lua`, or the action itself for one bound as a `:` command.
pub fn binding_label(b: &Binding) -> String {
    let same = |n: &str| match (b, binding_by_name(n)) {
        (Binding::Action(a), Ok(Binding::Action(x))) => *a == x,
        (Binding::Char(c), Ok(Binding::Char(x))) => *c == x,
        _ => false,
    };
    match b {
        Binding::Prefix(_) => "+prefix".to_string(),
        Binding::Action(Action::CallLua(_)) => "lua".to_string(),
        Binding::Action(Action::Custom(name)) => name.clone(),
        _ => match ACTIONS.iter().map(|(n, _)| n).find(|n| same(n)) {
            Some(n) => n.to_string(),
            None => match b {
                Binding::Action(a) => format!("{a:?}"),
                _ => "?".to_string(),
            },
        },
    }
}

/// Resolves an action name (or a `:` command that yields one action) to a binding.
pub fn binding_by_name(name: &str) -> Result<Binding, String> {
    if let Some(cmd) = name.strip_prefix(':') {
        let mut actions = typed::parse(cmd)?;
        return match actions.len() {
            0 => Err(format!("unknown action: {name}")),
            1 => Ok(Binding::Action(actions.remove(0))),
            _ => Err(format!("binds more than one action: {name}")),
        };
    }
    let act = Binding::Action;
    let mv = |m: Motion| Binding::Action(Action::Move(m));
    let find = |kind, forward| Binding::Char(CharAction::Find { kind, forward });
    Ok(match name {
        "move_char_left" => mv(Motion::CharLeft),
        "move_char_right" => mv(Motion::CharRight),
        "move_line_down" => mv(Motion::LineDown),
        "move_line_up" => mv(Motion::LineUp),
        "move_display_line_down" => mv(Motion::DisplayLineDown),
        "move_display_line_up" => mv(Motion::DisplayLineUp),
        "move_next_word_start" => mv(Motion::NextWordStart),
        "move_prev_word_start" => mv(Motion::PrevWordStart),
        "move_next_word_end" => mv(Motion::NextWordEnd),
        "move_next_long_word_start" => mv(Motion::NextLongWordStart),
        "move_prev_long_word_start" => mv(Motion::PrevLongWordStart),
        "move_next_long_word_end" => mv(Motion::NextLongWordEnd),
        "move_line_start" => mv(Motion::LineStart),
        "move_line_end" => mv(Motion::LineEnd),
        "move_file_start" => mv(Motion::FileStart),
        "move_file_end" => mv(Motion::FileEnd),
        "goto_line" => act(Action::GotoLine),
        "move_first_non_whitespace" => mv(Motion::FirstNonWhitespace),
        "find_to_forward" => find(FindKind::To, true),
        "find_till_forward" => find(FindKind::Till, true),
        "find_to_backward" => find(FindKind::To, false),
        "find_till_backward" => find(FindKind::Till, false),
        "replace_char" => Binding::Char(CharAction::Replace),
        "select_register" => Binding::Char(CharAction::SelectRegister),
        "set_mark" => Binding::Char(CharAction::SetMark),
        "goto_mark" => Binding::Char(CharAction::GotoMark),
        "jump_alternate" => act(Action::JumpAlternate),
        "goto_older_change" => act(Action::GotoChange { older: true }),
        "goto_newer_change" => act(Action::GotoChange { older: false }),
        "insert_before" => act(Action::EnterInsert(InsertPos::Before)),
        "insert_after" => act(Action::EnterInsert(InsertPos::After)),
        "insert_line_start" => act(Action::EnterInsert(InsertPos::LineStart)),
        "insert_line_end" => act(Action::EnterInsert(InsertPos::LineEnd)),
        "open_line_below" => act(Action::OpenLine { below: true }),
        "open_line_above" => act(Action::OpenLine { below: false }),
        "exit_insert" => act(Action::ExitInsert),
        "insert_newline" => act(Action::InsertNewline),
        "insert_tab" => act(Action::InsertTab),
        "delete_backward" => act(Action::DeleteBackward),
        "delete_forward" => act(Action::DeleteForward),
        "delete" => act(Action::Delete),
        "change" => act(Action::Change),
        "yank" => act(Action::Yank),
        "paste_after" => act(Action::Paste { before: false }),
        "paste_before" => act(Action::Paste { before: true }),
        "paste_clipboard" => act(Action::PasteClipboard),
        "indent" => act(Action::Indent),
        "unindent" => act(Action::Unindent),
        "toggle_extend" => act(Action::ToggleExtend),
        "select_line" => act(Action::SelectLine),
        "select_all" => act(Action::SelectAll),
        "collapse_selection" => act(Action::CollapseSelection),
        "flip_selection" => act(Action::FlipSelection),
        "keep_primary" => act(Action::KeepPrimary),
        "remove_primary" => act(Action::RemovePrimary),
        "copy_selection_below" => act(Action::CopySelectionBelow),
        "select_regex" => act(Action::OpenPrompt(PromptKind::Regex(RegexOp::Select))),
        "split_selection" => act(Action::OpenPrompt(PromptKind::Regex(RegexOp::Split))),
        "keep_selections" => act(Action::OpenPrompt(PromptKind::Regex(RegexOp::Keep))),
        "remove_selections" => act(Action::OpenPrompt(PromptKind::Regex(RegexOp::Remove))),
        "split_selection_on_newline" => act(Action::SplitLines),
        "join_selections" => act(Action::JoinLines),
        "switch_case" => act(Action::ChangeCase(Case::Switch)),
        "switch_to_lowercase" => act(Action::ChangeCase(Case::Lower)),
        "switch_to_uppercase" => act(Action::ChangeCase(Case::Upper)),
        "trim_selections" => act(Action::TrimSelections),
        "align_selections" => act(Action::AlignSelections),
        "replace_with_yanked" => act(Action::ReplaceWithYanked),
        "shell_pipe" => act(Action::OpenPrompt(PromptKind::Shell(ShellOp::Pipe))),
        "shell_pipe_to" => act(Action::OpenPrompt(PromptKind::Shell(ShellOp::PipeTo))),
        "shell_insert_output" => act(Action::OpenPrompt(PromptKind::Shell(ShellOp::Insert))),
        "shell_append_output" => act(Action::OpenPrompt(PromptKind::Shell(ShellOp::Append))),
        "undo" => act(Action::Undo),
        "redo" => act(Action::Redo),
        "earlier" => act(Action::Earlier(1)),
        "later" => act(Action::Later(1)),
        "search_forward" => act(Action::OpenPrompt(PromptKind::Search { forward: true })),
        "search_backward" => act(Action::OpenPrompt(PromptKind::Search { forward: false })),
        "search_next" => act(Action::SearchNext),
        "search_prev" => act(Action::SearchPrev),
        "search_selection" => act(Action::SearchSelection),
        "clear_search_highlight" => act(Action::ClearSearchHighlight),
        "freeze" => act(Action::Freeze),
        "unfreeze" => act(Action::Unfreeze),
        "normal_escape" => act(Action::NormalEscape),
        "which_key" => act(Action::WhichKey { all: false }),
        "which_key_all" => act(Action::WhichKey { all: true }),
        "filter_items" => act(Action::FilterItems),
        "explorer_open" => act(Action::ExplorerOpen),
        "explorer_multibuffer" => act(Action::ExplorerMultibuffer),
        "explorer_parent" => act(Action::ExplorerParent),
        "explorer_toggle_hidden" => act(Action::ExplorerToggleHidden),
        "explorer_toggle_ignored" => act(Action::ExplorerToggleIgnored),
        "explorer_toggle_regex" => act(Action::ExplorerToggleRegex),
        "explorer_toggle_collapse" => act(Action::ExplorerToggleCollapse),
        "explorer_toggle_preview" => act(Action::ExplorerTogglePreview),
        "command_prompt" => act(Action::OpenPrompt(PromptKind::Command)),
        "page_down" => act(Action::ScrollPage { down: true }),
        "page_up" => act(Action::ScrollPage { down: false }),
        "align_view_center" => act(Action::AlignView(Align::Center)),
        "align_view_top" => act(Action::AlignView(Align::Top)),
        "align_view_bottom" => act(Action::AlignView(Align::Bottom)),
        "scroll_down" => act(Action::ScrollLines(1)),
        "scroll_up" => act(Action::ScrollLines(-1)),
        "fold_toggle" => act(Action::Fold(FoldOp::Toggle)),
        "fold_close" => act(Action::Fold(FoldOp::Close)),
        "fold_open" => act(Action::Fold(FoldOp::Open)),
        "fold_close_subtree" => act(Action::Fold(FoldOp::CloseSubtree)),
        "fold_open_subtree" => act(Action::Fold(FoldOp::OpenSubtree)),
        "fold_close_all" => act(Action::Fold(FoldOp::CloseAll)),
        "fold_open_all" => act(Action::Fold(FoldOp::OpenAll)),
        "expand_selection" => act(Action::SelectNode(NodeOp::Expand)),
        "shrink_selection" => act(Action::SelectNode(NodeOp::Shrink)),
        "select_next_sibling" => act(Action::SelectNode(NodeOp::Next)),
        "select_prev_sibling" => act(Action::SelectNode(NodeOp::Prev)),
        "fold_more" => act(Action::Fold(FoldOp::More)),
        "fold_less" => act(Action::Fold(FoldOp::Less)),
        "goto_window_top" => act(Action::GotoWindow(Align::Top)),
        "goto_window_center" => act(Action::GotoWindow(Align::Center)),
        "goto_window_bottom" => act(Action::GotoWindow(Align::Bottom)),
        "extend_to_line_bounds" => act(Action::ExtendToLineBounds),
        "shrink_to_line_bounds" => act(Action::ShrinkToLineBounds),
        "increment" => act(Action::Increment(1)),
        "decrement" => act(Action::Increment(-1)),
        "save_selection" => act(Action::SaveSelection),
        "open_excerpt" => act(Action::OpenExcerpt),
        "goto_next_buffer" => act(Action::CycleBuffer { forward: true }),
        "goto_previous_buffer" => act(Action::CycleBuffer { forward: false }),
        "rotate_selections_forward" => act(Action::RotatePrimary { forward: true }),
        "rotate_selections_backward" => act(Action::RotatePrimary { forward: false }),
        "match_brackets" => act(Action::MatchBracket),
        "repeat_last_motion" => act(Action::RepeatFind),
        "goto_last_accessed_file" => act(Action::GotoPreviousBuffer),
        "ensure_selections_forward" => act(Action::EnsureForward),
        "delete_selection_noyank" => act(Action::DeleteNoYank),
        "change_selection_noyank" => act(Action::ChangeNoYank),
        "record_macro" => act(Action::RecordMacro),
        "replay_macro" => act(Action::ReplayMacro),
        // `repeat_last_insert`: its name before `.` repeated any change.
        "repeat_last_change" | "repeat_last_insert" => act(Action::RepeatChange),
        "delete_word_backward" => act(Action::DeleteWordBackward),
        "delete_to_line_start" => act(Action::DeleteToLineStart),
        "delete_to_line_end" => act(Action::DeleteToLineEnd),
        "scroll_half_page_down" => act(Action::ScrollHalfPage { down: true }),
        "scroll_half_page_up" => act(Action::ScrollHalfPage { down: false }),
        "split_vertical" => act(Action::SplitPane(Axis::Row)),
        "split_horizontal" => act(Action::SplitPane(Axis::Column)),
        "focus_left" => act(Action::FocusPane(Direction::Left)),
        "focus_down" => act(Action::FocusPane(Direction::Down)),
        "focus_up" => act(Action::FocusPane(Direction::Up)),
        "focus_right" => act(Action::FocusPane(Direction::Right)),
        "swap_left" => act(Action::SwapPane(Direction::Left)),
        "swap_down" => act(Action::SwapPane(Direction::Down)),
        "swap_up" => act(Action::SwapPane(Direction::Up)),
        "swap_right" => act(Action::SwapPane(Direction::Right)),
        "resize_wider" => act(Action::ResizePane(Axis::Row, 1)),
        "resize_narrower" => act(Action::ResizePane(Axis::Row, -1)),
        "resize_taller" => act(Action::ResizePane(Axis::Column, 1)),
        "resize_shorter" => act(Action::ResizePane(Axis::Column, -1)),
        "equalize_panes" => act(Action::EqualizePanes),
        "pin_buffer" => act(Action::TogglePin),
        "dismiss_toasts" => act(Action::DismissToasts),
        "goto_next_reference" => act(Action::GotoReference(true)),
        "toggle_signature" => act(Action::ToggleSignature),
        "goto_prev_reference" => act(Action::GotoReference(false)),
        "move_tab_left" => act(Action::MoveTab(-1)),
        "move_tab_right" => act(Action::MoveTab(1)),
        "zoom_pane" => act(Action::ZoomPane),
        "close_pane" => act(Action::ClosePane { force: false }),
        "delete_buffer" => act(Action::DeleteBuffer {
            target: None,
            force: false,
        }),
        "delete_buffer_force" => act(Action::DeleteBuffer {
            target: None,
            force: true,
        }),
        "close_window" => act(Action::CloseWindow { force: false }),
        "close_space" => act(Action::CloseSpace { force: false }),
        "rename_space" => act(Action::RenameSpacePrompt),
        "write" => act(Action::Write { path: None }),
        "write_no_format" => act(Action::WriteRaw { path: None }),
        "write_quit" => act(Action::WriteQuit { force: false }),
        "write_all" => act(Action::WriteAll),
        "new_buffer" => act(Action::NewBuffer { force: false }),
        "detach" => act(Action::Detach),
        "reload_config" => act(Action::ReloadConfig),
        "goto_definition" => act(Action::LspGoto(GotoKind::Definition)),
        "goto_declaration" => act(Action::LspGoto(GotoKind::Declaration)),
        "goto_type_definition" => act(Action::LspGoto(GotoKind::TypeDefinition)),
        "goto_implementation" => act(Action::LspGoto(GotoKind::Implementation)),
        "hover" => act(Action::Hover),
        "inspect" => act(Action::Inspect { tree: false }),
        "inspect_tree" => act(Action::Inspect { tree: true }),
        "edit_query" => act(Action::EditQuery),
        "format" => act(Action::Format),
        "format_selections" => act(Action::FormatSelections),
        "completion" => act(Action::Complete),
        "rename_symbol" => act(Action::RenamePrompt),
        "code_action" => act(Action::CodeAction),
        "select_references" => act(Action::SelectReferences),
        "jump_backward" => act(Action::JumpBackward),
        "jump_forward" => act(Action::JumpForward),
        "goto_next_diagnostic" => act(Action::GotoDiagnostic(DiagJump::Next)),
        "goto_prev_diagnostic" => act(Action::GotoDiagnostic(DiagJump::Prev)),
        "goto_first_diagnostic" => act(Action::GotoDiagnostic(DiagJump::First)),
        "goto_last_diagnostic" => act(Action::GotoDiagnostic(DiagJump::Last)),
        "open_terminal" => act(Action::OpenTerminal {
            cmd: None,
            force: false,
        }),
        "terminal_enter" => act(Action::TerminalEnter),
        "terminal_interrupt" => act(Action::TerminalInterrupt),
        "terminal_prev_prompt" => act(Action::TerminalGotoPrompt { next: false }),
        "terminal_next_prompt" => act(Action::TerminalGotoPrompt { next: true }),
        "terminal_prev_output" => act(Action::TerminalGotoOutput { next: false }),
        "terminal_next_output" => act(Action::TerminalGotoOutput { next: true }),
        _ => return Err(format!("unknown action: {name}")),
    })
}

/// The built-in bindings: (scope, key string, action name).
pub const DEFAULT_KEYS: &[(Scope, &str, &str)] = &[
    (Scope::Normal, "h", "move_char_left"),
    (Scope::Normal, "left", "move_char_left"),
    (Scope::Normal, "l", "move_char_right"),
    (Scope::Normal, "right", "move_char_right"),
    (Scope::Normal, "j", "move_line_down"),
    (Scope::Normal, "down", "move_line_down"),
    (Scope::Normal, "k", "move_line_up"),
    (Scope::Normal, "up", "move_line_up"),
    (Scope::Normal, "g j", "move_display_line_down"),
    (Scope::Normal, "g k", "move_display_line_up"),
    (Scope::Normal, "g ;", "goto_older_change"),
    (Scope::Normal, "g ,", "goto_newer_change"),
    (Scope::Normal, "w", "move_next_word_start"),
    (Scope::Normal, "b", "move_prev_word_start"),
    (Scope::Normal, "e", "move_next_word_end"),
    (Scope::Normal, "W", "move_next_long_word_start"),
    (Scope::Normal, "B", "move_prev_long_word_start"),
    (Scope::Normal, "E", "move_next_long_word_end"),
    (Scope::Normal, "home", "move_line_start"),
    (Scope::Normal, "end", "move_line_end"),
    (Scope::Normal, "g g", "move_file_start"),
    (Scope::Normal, "g e", "move_file_end"),
    (Scope::Normal, "G", "goto_line"),
    (Scope::Normal, "g h", "move_line_start"),
    (Scope::Normal, "g l", "move_line_end"),
    (Scope::Normal, "g s", "move_first_non_whitespace"),
    (Scope::Normal, "f", "find_to_forward"),
    (Scope::Normal, "t", "find_till_forward"),
    (Scope::Normal, "F", "find_to_backward"),
    (Scope::Normal, "T", "find_till_backward"),
    (Scope::Normal, "r", "replace_char"),
    (Scope::Normal, "\"", "select_register"),
    (Scope::Normal, "i", "insert_before"),
    (Scope::Normal, "a", "insert_after"),
    (Scope::Normal, "I", "insert_line_start"),
    (Scope::Normal, "A", "insert_line_end"),
    (Scope::Normal, "o", "open_line_below"),
    (Scope::Normal, "O", "open_line_above"),
    (Scope::Normal, "v", "toggle_extend"),
    (Scope::Normal, "x", "select_line"),
    (Scope::Normal, "%", "select_all"),
    (Scope::Normal, ";", "collapse_selection"),
    (Scope::Normal, "alt-;", "flip_selection"),
    (Scope::Normal, ",", "keep_primary"),
    (Scope::Normal, "alt-,", "remove_primary"),
    (Scope::Normal, "C", "copy_selection_below"),
    (Scope::Normal, "s", "select_regex"),
    (Scope::Normal, "S", "split_selection"),
    (Scope::Normal, "K", "keep_selections"),
    (Scope::Normal, "alt-K", "remove_selections"),
    (Scope::Normal, "alt-s", "split_selection_on_newline"),
    (Scope::Normal, "J", "join_selections"),
    (Scope::Normal, "~", "switch_case"),
    (Scope::Normal, "g u", "switch_to_lowercase"),
    (Scope::Normal, "g U", "switch_to_uppercase"),
    (Scope::Normal, "alt-`", "switch_to_uppercase"),
    (Scope::Normal, "`", "set_mark"),
    (Scope::Normal, "'", "goto_mark"),
    (Scope::Normal, "_", "trim_selections"),
    (Scope::Normal, "&", "align_selections"),
    (Scope::Normal, "R", "replace_with_yanked"),
    (Scope::Normal, "|", "shell_pipe"),
    (Scope::Normal, "alt-|", "shell_pipe_to"),
    (Scope::Normal, "!", "shell_insert_output"),
    (Scope::Normal, "alt-!", "shell_append_output"),
    (Scope::Normal, "d", "delete"),
    (Scope::Normal, "c", "change"),
    (Scope::Normal, "y", "yank"),
    (Scope::Normal, "p", "paste_after"),
    (Scope::Normal, "P", "paste_before"),
    (Scope::Normal, ">", "indent"),
    (Scope::Normal, "<", "unindent"),
    (Scope::Normal, "u", "undo"),
    (Scope::Normal, "U", "redo"),
    (Scope::Normal, "alt-u", "earlier"),
    (Scope::Normal, "alt-U", "later"),
    (Scope::Normal, "/", "search_forward"),
    (Scope::Normal, "?", "which_key"),
    (Scope::Normal, "ctrl-?", "which_key_all"),
    (Scope::Normal, "f1", "which_key"),
    (Scope::Normal, "shift-f1", "which_key_all"),
    (Scope::Normal, "n", "search_next"),
    (Scope::Normal, "N", "search_prev"),
    (Scope::Normal, "*", "search_selection"),
    (Scope::Normal, "esc", "normal_escape"),
    (Scope::Normal, ":", "command_prompt"),
    (Scope::Normal, "pagedown", "page_down"),
    (Scope::Normal, "pageup", "page_up"),
    (Scope::Normal, "z z", "align_view_center"),
    (Scope::Normal, "z t", "align_view_top"),
    (Scope::Normal, "z b", "align_view_bottom"),
    (Scope::Normal, "z j", "scroll_down"),
    (Scope::Normal, "z k", "scroll_up"),
    (Scope::Normal, "z a", "fold_toggle"),
    (Scope::Normal, "z c", "fold_close"),
    (Scope::Normal, "z o", "fold_open"),
    (Scope::Normal, "z C", "fold_close_subtree"),
    (Scope::Normal, "z O", "fold_open_subtree"),
    (Scope::Normal, "z M", "fold_close_all"),
    (Scope::Normal, "z R", "fold_open_all"),
    (Scope::Normal, "alt-o", "expand_selection"),
    (Scope::Normal, "alt-i", "shrink_selection"),
    (Scope::Normal, "alt-n", "select_next_sibling"),
    (Scope::Normal, "alt-p", "select_prev_sibling"),
    (Scope::Normal, "z m", "fold_more"),
    (Scope::Normal, "z r", "fold_less"),
    (Scope::Normal, "g t", "goto_window_top"),
    (Scope::Normal, "g c", "goto_window_center"),
    (Scope::Normal, "g b", "goto_window_bottom"),
    (Scope::Normal, "X", "extend_to_line_bounds"),
    (Scope::Normal, "alt-x", "shrink_to_line_bounds"),
    (Scope::Normal, "ctrl-a", "increment"),
    (Scope::Normal, "ctrl-x", "decrement"),
    (Scope::Normal, "alt-enter", "open_excerpt"),
    (Scope::Normal, "g n", "goto_next_buffer"),
    (Scope::Normal, "g p", "goto_previous_buffer"),
    (Scope::Normal, ")", "rotate_selections_forward"),
    (Scope::Normal, "(", "rotate_selections_backward"),
    (Scope::Normal, "m m", "match_brackets"),
    (Scope::Normal, "alt-.", "repeat_last_motion"),
    (Scope::Normal, "g a", "goto_last_accessed_file"),
    (Scope::Normal, "alt-:", "ensure_selections_forward"),
    (Scope::Normal, "alt-d", "delete_selection_noyank"),
    (Scope::Normal, "alt-c", "change_selection_noyank"),
    (Scope::Normal, "Q", "record_macro"),
    (Scope::Normal, "q", "replay_macro"),
    (Scope::Normal, ".", "repeat_last_change"),
    (Scope::Normal, "ctrl-d", "scroll_half_page_down"),
    (Scope::Normal, "ctrl-u", "scroll_half_page_up"),
    (Scope::Normal, "ctrl-w v", "split_vertical"),
    (Scope::Normal, "ctrl-w s", "split_horizontal"),
    (Scope::Normal, "ctrl-w h", "focus_left"),
    (Scope::Normal, "ctrl-w j", "focus_down"),
    (Scope::Normal, "ctrl-w k", "focus_up"),
    (Scope::Normal, "ctrl-w l", "focus_right"),
    (Scope::Normal, "ctrl-w H", "swap_left"),
    (Scope::Normal, "ctrl-w J", "swap_down"),
    (Scope::Normal, "ctrl-w K", "swap_up"),
    (Scope::Normal, "ctrl-w L", "swap_right"),
    (Scope::Normal, "ctrl-w >", "resize_wider"),
    (Scope::Normal, "ctrl-w <", "resize_narrower"),
    (Scope::Normal, "ctrl-w +", "resize_taller"),
    (Scope::Normal, "ctrl-w -", "resize_shorter"),
    (Scope::Normal, "ctrl-w =", "equalize_panes"),
    (Scope::Normal, "ctrl-w z", "zoom_pane"),
    (Scope::Normal, "alt-m", "zoom_pane"),
    (Scope::Normal, "alt-P", "pin_buffer"),
    (Scope::Normal, "] ]", "goto_next_reference"),
    (Scope::Normal, "[ [", "goto_prev_reference"),
    (Scope::Normal, "ctrl-H", "move_tab_left"),
    (Scope::Normal, "ctrl-L", "move_tab_right"),
    (Scope::Normal, "ctrl-w q", "close_pane"),
    (Scope::Normal, "ctrl-w Q", "close_window"),
    (Scope::Normal, "ctrl-w X", "close_space"),
    (Scope::Normal, "ctrl-w Z", "detach"),
    (Scope::Normal, "g d", "goto_definition"),
    (Scope::Normal, "g D", "goto_declaration"),
    (Scope::Normal, "g y", "goto_type_definition"),
    (Scope::Normal, "g i", "goto_implementation"),
    (Scope::Normal, "space k", "hover"),
    (Scope::Normal, "=", "format_selections"),
    (Scope::Normal, "space r", "rename_symbol"),
    (Scope::Normal, "space a", "code_action"),
    (Scope::Normal, "space h", "select_references"),
    (Scope::Normal, "space u i", "inspect"),
    (Scope::Normal, "space u t", "inspect_tree"),
    (Scope::Normal, "space u T", "edit_query"),
    (Scope::Normal, "ctrl-b", "jump_backward"),
    (Scope::Normal, "ctrl-f", "jump_forward"),
    (Scope::Normal, "tab", "freeze"),
    (Scope::Normal, "] d", "goto_next_diagnostic"),
    (Scope::Normal, "[ d", "goto_prev_diagnostic"),
    (Scope::Normal, "] D", "goto_last_diagnostic"),
    (Scope::Normal, "[ D", "goto_first_diagnostic"),
    (Scope::Insert, "esc", "exit_insert"),
    (Scope::Insert, "enter", "insert_newline"),
    (Scope::Explorer, "enter", "explorer_open"),
    (Scope::Explorer, "alt-enter", "explorer_multibuffer"),
    (Scope::Explorer, "F", "filter_items"),
    (Scope::Explorer, "backspace", "explorer_parent"),
    (Scope::Explorer, "alt-h", "explorer_toggle_hidden"),
    (Scope::Explorer, "alt-i", "explorer_toggle_ignored"),
    (Scope::Explorer, "alt-r", "explorer_toggle_regex"),
    (Scope::Explorer, "alt-z", "explorer_toggle_collapse"),
    (Scope::Explorer, "alt-p", "explorer_toggle_preview"),
    (Scope::Terminal, "enter", "terminal_enter"),
    (Scope::Terminal, "ctrl-c", "terminal_interrupt"),
    (Scope::Insert, "tab", "insert_tab"),
    (Scope::Insert, "backspace", "delete_backward"),
    (Scope::Insert, "delete", "delete_forward"),
    (Scope::Insert, "left", "move_char_left"),
    (Scope::Insert, "right", "move_char_right"),
    (Scope::Insert, "up", "move_line_up"),
    (Scope::Insert, "down", "move_line_down"),
    (Scope::Insert, "home", "move_line_start"),
    (Scope::Insert, "end", "move_line_end"),
    (Scope::Insert, "ctrl-x", "completion"),
    (Scope::Insert, "ctrl-w", "delete_word_backward"),
    (Scope::Insert, "ctrl-u", "delete_to_line_start"),
    (Scope::Insert, "ctrl-k", "delete_to_line_end"),
    (Scope::Insert, "ctrl-v", "paste_clipboard"),
    (Scope::Insert, "ctrl-?", "which_key_all"),
    (Scope::Insert, "f1", "which_key"),
    (Scope::Insert, "alt-k", "toggle_signature"),
    (Scope::Insert, "shift-f1", "which_key_all"),
];

#[derive(Clone, Debug, Default)]
pub struct Keymaps {
    normal: Keymap,
    insert: Keymap,
    extend: Keymap,
    explorer: Keymap,
    terminal: Keymap,
}

impl Keymaps {
    /// Builds the default keymaps from `DEFAULT_KEYS`. Panics on a bad row.
    pub fn defaults() -> Keymaps {
        let mut ks = Keymaps::default();
        for (scope, keys, name) in DEFAULT_KEYS {
            let keys = parse_keys(keys).unwrap_or_else(|e| panic!("bad default key {keys:?}: {e}"));
            let b = binding_by_name(name).unwrap_or_else(|e| panic!("bad default {name:?}: {e}"));
            ks.bind(*scope, &keys, Some(b));
        }
        // Extend starts as a copy of Normal, so Esc is added after the Normal rows.
        ks.extend.bind(
            &parse_keys("esc").expect("esc parses"),
            binding_by_name("toggle_extend").expect("toggle_extend exists"),
        );
        ks
    }

    /// Binds (or with `None`, unbinds) `keys`. `Scope::Normal` also applies to Extend.
    pub fn bind(&mut self, scope: Scope, keys: &[Key], b: Option<Binding>) {
        let maps: &mut [&mut Keymap] = match scope {
            Scope::Normal => &mut [&mut self.normal, &mut self.extend],
            Scope::Extend => &mut [&mut self.extend],
            Scope::Insert => &mut [&mut self.insert],
            Scope::Explorer => &mut [&mut self.explorer],
            Scope::Terminal => &mut [&mut self.terminal],
        };
        for m in maps {
            match &b {
                Some(b) => m.bind(keys, b.clone()),
                None => m.unbind(keys),
            }
        }
    }

    /// Sets (or clears) the which-key label of `keys` in `scope`.
    pub fn set_label(&mut self, scope: Scope, keys: &[Key], label: Option<String>) {
        let maps: &mut [&mut Keymap] = match scope {
            Scope::Normal => &mut [&mut self.normal, &mut self.extend],
            Scope::Extend => &mut [&mut self.extend],
            Scope::Insert => &mut [&mut self.insert],
            Scope::Explorer => &mut [&mut self.explorer],
            Scope::Terminal => &mut [&mut self.terminal],
        };
        for m in maps {
            m.set_label(keys, label.clone());
        }
    }

    /// Normal and Extend keys of explorer buffers.
    pub fn explorer(&self) -> &Keymap {
        &self.explorer
    }

    /// Normal and Extend keys of terminal buffers.
    pub fn terminal(&self) -> &Keymap {
        &self.terminal
    }

    pub fn mode(&self, mode: Mode) -> &Keymap {
        match mode {
            Mode::Normal => &self.normal,
            Mode::Insert => &self.insert,
            Mode::Extend => &self.extend,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(m: &Keymap, s: &str) -> Binding {
        let ks = parse_keys(s).unwrap();
        let mut b = m.get(&ks[0]).cloned();
        for k in &ks[1..] {
            b = match b {
                Some(Binding::Prefix(inner)) => inner.get(k).cloned(),
                _ => None,
            };
        }
        b.unwrap_or_else(|| panic!("{s} unbound"))
    }

    #[test]
    fn default_rows_all_valid() {
        for (_, keys, name) in DEFAULT_KEYS {
            assert!(parse_keys(keys).is_ok(), "{keys}");
            assert!(binding_by_name(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn action_names_resolve_and_label() {
        for (n, _) in ACTIONS {
            assert_eq!(binding_label(&binding_by_name(n).unwrap()), *n);
        }
        let k = Keymaps::defaults();
        assert_eq!(
            binding_label(&resolve(k.mode(Mode::Normal), "g")),
            "+prefix"
        );
        assert_eq!(binding_label(&Binding::Action(Action::CallLua(0))), "lua");
    }

    #[test]
    fn names_resolve() {
        assert!(matches!(
            binding_by_name("undo"),
            Ok(Binding::Action(Action::Undo))
        ));
        assert!(matches!(
            binding_by_name(":w"),
            Ok(Binding::Action(Action::Write { path: None }))
        ));
        assert_eq!(
            binding_by_name(":vs x").unwrap_err(),
            "binds more than one action: :vs x"
        );
        assert_eq!(binding_by_name("nope").unwrap_err(), "unknown action: nope");
    }

    #[test]
    fn defaults_match_previous_map() {
        let ks = Keymaps::defaults();
        let n = ks.mode(Mode::Normal);
        assert!(matches!(
            resolve(n, "h"),
            Binding::Action(Action::Move(Motion::CharLeft))
        ));
        assert!(matches!(
            resolve(n, "g g"),
            Binding::Action(Action::Move(Motion::FileStart))
        ));
        assert!(matches!(
            resolve(n, "ctrl-w v"),
            Binding::Action(Action::SplitPane(Axis::Row))
        ));
        assert!(matches!(
            resolve(n, "f"),
            Binding::Char(CharAction::Find {
                kind: FindKind::To,
                forward: true
            })
        ));
        assert!(matches!(
            resolve(n, "\""),
            Binding::Char(CharAction::SelectRegister)
        ));
        assert!(matches!(
            resolve(n, "alt-u"),
            Binding::Action(Action::Earlier(1))
        ));
        assert!(matches!(
            resolve(ks.mode(Mode::Insert), "esc"),
            Binding::Action(Action::ExitInsert)
        ));
        let e = ks.mode(Mode::Extend);
        assert!(matches!(
            resolve(e, "esc"),
            Binding::Action(Action::ToggleExtend)
        ));
        assert!(matches!(
            resolve(e, "h"),
            Binding::Action(Action::Move(Motion::CharLeft))
        ));
    }
}
