//! The keyboard system.
//!
//! One table (`SHORTCUTS`, grouped by [`ShortcutGroup`]) is the single source
//! of truth for both the keybindings and the help overlay (UX audit E2): a key
//! that works is a key that is listed. The WCAG 2.1.4 `single_keys` toggle
//! suppresses every single-character key globally while `⌘` chords, `Esc`,
//! `Enter`, `Backspace`/`Delete` and the arrow keys stay active.
//! [`resolve_escape`] is the pure, testable Esc cascade for the shell.

use std::sync::LazyLock;

use ferripost_core::i18n::StringKey;
use gpui::actions;

actions!(
    ferripost,
    [
        OpenPalette,
        OpenHelp,
        OpenSettings,
        NewCompose,
        GoInbox,
        GoWaiting,
        GoTasks,
        GoCalendar,
        GoFerris,
        Dictate,
        PickTemplate,
        ToggleFerrisBar,
        SendMail,
        UndoAction,
        CutText,
        CopyText,
        PasteText,
        SelectAllText,
        TextSizeUp,
        TextSizeDown,
        TextSizeReset,
        MoveNext,
        MovePrev,
        ArchiveMail,
        DeleteMail,
        ReplyMail,
        ReplyAllMail,
        ForwardMail,
        RedraftMail,
        SummarizeMail,
        AcceptTask,
        DismissTask,
        OpenOverrideMenu,
        ToggleRead,
        ToggleFlag,
        ToggleNeedsYou,
        DropWaiting,
        ToggleTaskDone,
        OpenTaskThread,
        EscapeCascade,
        // ToggleSidebar, NextTheme and ToggleMode are declared by `shell.rs`.
        AccountHotkey0,
        AccountHotkey1,
        AccountHotkey2,
        AccountHotkey3,
        AccountHotkey4,
        AccountHotkey5,
        AccountHotkey6,
        AccountHotkey7,
        AccountHotkey8,
        AccountHotkey9,
    ]
);

/// Reading pane actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailKeyAction {
    File,
    Snooze,
    Move,
    Reply,
    ReplyAll,
    Redraft,
    Summarize,
    TaskAccept,
    TaskDismiss,
    Override,
    Dictate,
    Undo,
    Forward,
    Delete,
    ToggleRead,
    ToggleFlag,
}

/// One single-key mail shortcut (`KeyboardEvent.key` values as `&str`).
#[derive(Clone, Copy, Debug)]
pub struct MailKeyBinding {
    pub action: MailKeyAction,
    /// Only for inbox mail, also while it is snoozed (not Sent/Junk), where a reply composer exists.
    pub inbox_only: bool,
    /// Only while the inbox view is shown. `undo` works from every view.
    pub inbox_view: bool,
    /// Destructive: fires once per press, never on key repeat.
    pub once: bool,
}

const fn binding(
    action: MailKeyAction,
    inbox_only: bool,
    inbox_view: bool,
    once: bool,
) -> MailKeyBinding {
    MailKeyBinding {
        action,
        inbox_only,
        inbox_view,
        once,
    }
}

/// Single-key inbox shortcuts in display order.
pub const MAIL_KEYS: &[(&str, MailKeyBinding)] = &[
    // Held down, it would go on with the mails below a group.
    ("e", binding(MailKeyAction::File, true, true, true)),
    ("b", binding(MailKeyAction::Snooze, true, true, true)),
    ("o", binding(MailKeyAction::Move, false, true, true)),
    ("r", binding(MailKeyAction::Reply, true, true, false)),
    ("a", binding(MailKeyAction::ReplyAll, true, true, false)),
    ("R", binding(MailKeyAction::Redraft, true, true, false)),
    ("S", binding(MailKeyAction::Summarize, false, true, false)),
    ("t", binding(MailKeyAction::TaskAccept, true, true, false)),
    ("x", binding(MailKeyAction::TaskDismiss, true, true, false)),
    ("l", binding(MailKeyAction::Override, true, true, false)),
    ("v", binding(MailKeyAction::Dictate, true, true, false)),
    ("z", binding(MailKeyAction::Undo, false, false, false)),
    ("f", binding(MailKeyAction::Forward, false, true, false)),
    (
        "Backspace",
        binding(MailKeyAction::Delete, false, true, true),
    ),
    ("Delete", binding(MailKeyAction::Delete, false, true, true)),
    ("#", binding(MailKeyAction::Delete, false, true, true)),
    ("u", binding(MailKeyAction::ToggleRead, false, true, false)),
    ("s", binding(MailKeyAction::ToggleFlag, false, true, false)),
];

/// The key(s) bound to a mail action, in table order (`mailKeysFor`).
pub fn mail_keys_for(action: MailKeyAction) -> Vec<&'static str> {
    MAIL_KEYS
        .iter()
        .filter(|(_, binding)| binding.action == action)
        .map(|(key, _)| *key)
        .collect()
}

/// The binding for one pressed key, if any.
pub fn mail_key_binding(key: &str) -> Option<&'static MailKeyBinding> {
    MAIL_KEYS
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, binding)| binding)
}

/// Keys without a modifier that the keymap treats as shortcuts. WCAG 2.1.4
/// only covers character keys, so Esc, Enter and the arrow keys keep working
/// when single-key shortcuts are turned off.
pub fn is_character_key(key: &str) -> bool {
    key.chars().count() == 1
}

/// Whether one pressed key may act as a command under the WCAG 2.1.4 toggle:
/// with `single_keys` off, character keys are plain typing, never commands.
pub fn key_allowed(key: &str, single_keys: bool) -> bool {
    single_keys || !is_character_key(key)
}

/// Printable input only. Modified command chords remain available to GPUI.
pub(crate) fn typed_text(event: &gpui::KeyDownEvent) -> Option<&str> {
    let key = &event.keystroke;
    if key.modifiers.platform || key.modifiers.control {
        return None;
    }
    key.key_char
        .as_deref()
        .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
        .or_else(|| (key.key == "space").then_some(" "))
}

pub(crate) fn edit_line(text: &mut String, event: &gpui::KeyDownEvent) -> bool {
    if event.keystroke.key == "backspace" && !event.keystroke.modifiers.modified() {
        return text.pop().is_some();
    }
    if let Some(input) = typed_text(event) {
        text.push_str(input);
        return true;
    }
    false
}

/// Single-line form input. Only read the pasteboard on an explicit paste.
pub(crate) fn edit_form_field(
    value: &mut String,
    event: &gpui::KeyDownEvent,
    cx: &gpui::App,
) -> bool {
    if event.keystroke.modifiers.platform && event.keystroke.key == "v" {
        let Some(text) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .map(zeroize::Zeroizing::new)
        else {
            return false;
        };
        if value.len() + text.len() > 4096 || text.contains(char::is_control) {
            return false;
        }
        value.push_str(&text);
        return true;
    }
    (value.len() < 4096 || event.keystroke.key == "backspace") && edit_line(value, event)
}

/// The task groups of the help sheet (`SHORTCUT_GROUPS`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutGroup {
    Read,
    Write,
    Organize,
    Navigate,
    Calendar,
}

impl ShortcutGroup {
    pub const ALL: [Self; 5] = [
        Self::Read,
        Self::Write,
        Self::Organize,
        Self::Navigate,
        Self::Calendar,
    ];

    pub fn label(self) -> StringKey {
        match self {
            Self::Read => StringKey::HelpGroupRead,
            Self::Write => StringKey::HelpGroupWrite,
            Self::Organize => StringKey::HelpGroupOrganize,
            Self::Navigate => StringKey::HelpGroupNavigate,
            Self::Calendar => StringKey::HelpGroupCalendar,
        }
    }
}

/// One row of the help sheet: alternative key chords (each as `mod+shift+x`
/// with mod = ⌘, or a bare key) and the localized label.
#[derive(Clone, Copy, Debug)]
pub struct ShortcutHelp {
    pub group: ShortcutGroup,
    pub keys: &'static [&'static str],
    pub label: StringKey,
}

const fn shortcut(
    group: ShortcutGroup,
    keys: &'static [&'static str],
    label: StringKey,
) -> ShortcutHelp {
    ShortcutHelp { group, keys, label }
}

/// The keys bound to a mail action as a static slice, derived from
/// [`MAIL_KEYS`] (single source of truth — no hand-copied key lists).
/// Leaks one tiny slice per action, once, inside the [`SHORTCUTS`] init.
fn mail_keys_static(action: MailKeyAction) -> &'static [&'static str] {
    Box::leak(mail_keys_for(action).into_boxed_slice())
}

/// Everything the `?` help lists, grouped by task (`SHORTCUTS`). The single
/// source of truth for keybindings and the help overlay alike. Built lazily
/// so the mail entries derive from [`MAIL_KEYS`] instead of hand-copied
/// key lists.
#[rustfmt::skip]
pub static SHORTCUTS: LazyLock<Vec<ShortcutHelp>> = LazyLock::new(|| {
    fn mail(action: MailKeyAction) -> &'static [&'static str] {
        mail_keys_static(action)
    }
    use ShortcutGroup as G;
    use StringKey as K;
    vec![
        shortcut(G::Read, &["j", "k"], K::HelpMove),
        shortcut(G::Read, mail(MailKeyAction::Summarize), K::HelpSummarize),
        shortcut(G::Read, &["i"], K::HelpNeedsYou),
        shortcut(G::Read, &["0", "1…9"], K::HelpFilter),
        shortcut(G::Write, &["mod+n"], K::HelpNewMail),
        shortcut(G::Write, mail(MailKeyAction::Reply), K::HelpReply),
        shortcut(G::Write, mail(MailKeyAction::ReplyAll), K::HelpReplyAll),
        shortcut(G::Write, &["mod+shift+a"], K::HelpReplyScopeToggle),
        shortcut(G::Write, &["mod+shift+c", "mod+shift+b"], K::HelpRevealCcBcc),
        shortcut(G::Write, &["mod+d", "v"], K::HelpDictate),
        shortcut(G::Write, &["mod+shift+t"], K::ComposeTemplate),
        shortcut(G::Write, &["mod+j"], K::HelpIdeaToMail),
        shortcut(G::Write, mail(MailKeyAction::Redraft), K::HelpRedraft),
        shortcut(G::Write, mail(MailKeyAction::Forward), K::HelpForward),
        shortcut(G::Write, &["mod+enter"], K::HelpSend),
        shortcut(G::Write, &["mod+shift+enter"], K::SendLater),
        shortcut(G::Write, &["enter"], K::HelpEnter),
        shortcut(G::Write, &["escape"], K::HelpLeaveEditor),
        shortcut(G::Organize, &["m"], K::HelpSelect),
        shortcut(G::Organize, &["J", "K"], K::HelpSelectRange),
        shortcut(G::Organize, &["M"], K::HelpSelectSender),
        shortcut(G::Organize, &["mod+a"], K::HelpSelectAll),
        shortcut(G::Organize, mail(MailKeyAction::File), K::HelpFile),
        shortcut(G::Organize, mail(MailKeyAction::Snooze), K::HelpSnooze),
        shortcut(G::Organize, mail(MailKeyAction::Move), K::Move),
        shortcut(G::Organize, mail(MailKeyAction::Delete), K::HelpDelete),
        shortcut(G::Organize, mail(MailKeyAction::ToggleRead), K::HelpToggleRead),
        shortcut(G::Organize, mail(MailKeyAction::ToggleFlag), K::HelpFlag),
        shortcut(G::Organize, mail(MailKeyAction::Undo), K::HelpUndo),
        shortcut(G::Organize, &["mod+z"], K::HelpUndoSend),
        shortcut(G::Organize, &["t", "x"], K::HelpTask),
        shortcut(G::Organize, mail(MailKeyAction::Override), K::HelpOverride),
        shortcut(G::Organize, &["d"], K::HelpWaitingDrop),
        shortcut(G::Organize, &["space"], K::HelpTaskToggle),
        shortcut(G::Organize, &["o"], K::HelpTaskOpenSource),
        shortcut(G::Navigate, &["/", "mod+k", "mod+f"], K::HelpSearch),
        shortcut(G::Navigate, &["mod+1…4"], K::HelpViews),
        shortcut(G::Navigate, &["mod+,"], K::HelpSettings),
        shortcut(G::Navigate, &["n"], K::HelpFerrisNew),
        shortcut(G::Navigate, &["?", "mod+/"], K::HelpShowHelp),
        shortcut(G::Calendar, &["d", "w", "m", "t"], K::HelpCalView),
        shortcut(G::Calendar, &["j", "k", "arrowleft", "arrowright"], K::HelpCalMove),
        shortcut(G::Calendar, &["n", "enter", "backspace"], K::HelpCalEvent),
    ]
});

/// Display glyph of one chord part (`KEY_GLYPHS`).
fn key_glyph(part: &str) -> Option<&'static str> {
    Some(match part {
        "mod" => "⌘",
        "shift" => "⇧",
        "alt" => "⌥",
        "enter" => "↵",
        "space" => "Space",
        "escape" => "Esc",
        "backspace" => "⌫",
        "delete" => "⌦",
        "arrowleft" => "←",
        "arrowright" => "→",
        "arrowup" => "↑",
        "arrowdown" => "↓",
        _ => return None,
    })
}

/// Display form of one chord: `mod+shift+a` → `⌘⇧A`, `R` → `⇧R`, `j` → `j`.
/// Upper-case single keys are typed with Shift, so they show the Shift glyph.
pub fn format_chord(chord: &str) -> String {
    let mut parts = chord.split('+');
    let Some(key) = parts.next_back() else {
        return String::new();
    };
    let mods: String = parts.filter_map(key_glyph).collect();
    if let Some(glyph) = key_glyph(&key.to_lowercase()) {
        return format!("{mods}{glyph}");
    }
    if key.chars().count() == 1 && key != key.to_lowercase() {
        return format!("{mods}⇧{key}");
    }
    if mods.is_empty() {
        key.to_owned()
    } else {
        format!("{mods}{}", key.to_uppercase())
    }
}

/// A chord without modifier that types a character (j, ?, 1…9), not Esc or ↵.
pub fn is_character_chord(chord: &str) -> bool {
    if chord == "space" {
        return true;
    }
    !chord.contains('+') && key_glyph(&chord.to_lowercase()).is_none()
}

/// The chords of an entry the help should show. With single-key shortcuts
/// turned off only ⌘ chords and Esc/↵/arrows remain; an entry left without
/// any chord is hidden.
pub fn visible_chords(entry: &ShortcutHelp, single_keys: bool) -> Vec<&str> {
    entry
        .keys
        .iter()
        .copied()
        .filter(|chord| single_keys || !is_character_chord(chord))
        .collect()
}

/// The views of the app shell, as far as the Esc cascade distinguishes them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum View {
    Inbox,
    Waiting,
    Tasks,
    Calendar,
    Compose,
    Settings,
    Chat,
}

/// The composer state the cascade reads (`useComposer`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ComposerState {
    /// `comp.mode !== 'idle'` — a reply/forward composer is open.
    pub mode_active: bool,
    /// `comp.threadKey !== null`.
    pub thread_open: bool,
    /// `comp.text.trim()` is empty.
    pub text_empty: bool,
}

/// The calendar sub-state the cascade closes in order
/// (`deleteTarget → quick → editor → selKey`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CalendarState {
    pub delete_target: bool,
    pub quick: bool,
    pub editor: bool,
    pub sel_key: bool,
}

/// What lies over the whole window. Only one at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Overlay {
    Palette,
    Help,
    /// Chooses the category of a mail.
    OverrideMenu,
    /// Asks for a day and a time.
    TimeMenu,
    /// Asks for a folder to move mail into.
    FolderMenu,
    /// Chooses a text template for the mail that is being written.
    TemplateMenu,
    /// Asks before a newsletter is left.
    Unsubscribe,
}

/// Everything [`resolve_escape`] needs to know about the current UI.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EscapeState {
    pub overlay: Option<Overlay>,
    /// The onboarding wizard replaces the entire shell (no account yet).
    pub onboarding_open: bool,
    /// Update notices banner is showing.
    pub update_notices_open: bool,
    /// The report-problem dialog is open (any view).
    pub report_problem_open: bool,
    /// The add-account dialog is open (any view).
    pub add_account_open: bool,
    /// A confirmation dialog (delete/disconnect) is armed.
    pub confirm_dialog_open: bool,
    pub view: Option<View>,
    /// Ferris search field holds a query (view == Chat).
    pub ferris_query: bool,
    pub calendar: CalendarState,
    pub composer: ComposerState,
    /// Several mails are picked in the list.
    pub group_picked: bool,
    /// The event target is an input/textarea/contenteditable.
    pub typing: bool,
}

/// Resolve one press of Esc, starting with the topmost overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscapeTarget {
    CloseOverlay,
    /// Close the topmost modal dialog (confirm → add-account → report).
    CloseConfirmDialog,
    CloseAddAccount,
    CloseReportProblem,
    /// Dismiss the update notices banner.
    CloseUpdateNotices,
    /// The onboarding wizard handles Esc itself (no-op at shell level).
    OnboardingEscape,
    /// Clear Ferris search field before anything else in the chat view.
    FerrisQueryClear,
    CalendarDeleteTarget,
    CalendarQuickCreate,
    CalendarEditor,
    CalendarSelection,
    /// File the draft and return to the inbox (Design 3a).
    ComposeEscape,
    /// Back to the mail from settings (outside a field and any dialog).
    SettingsBack,
    /// Abort a running nudge dictation or rephrasing.
    WaitingEscape,
    /// The open composer (reply/forward) handles Esc itself.
    ComposerEscape,
    /// Esc outside the editor with an empty reply open: close it (C2). The
    /// first Esc inside the editor only blurs it.
    InboxComposerClose,
    /// Let go of the picked mails.
    GroupClear,
    /// Nothing handles Esc.
    None,
}

/// The pure Esc cascade. Topmost modal first — an open dialog or wizard
/// always takes precedence over the view behind it:
/// Overlay → ConfirmDialog → AddAccount →
/// ReportProblem → UpdateNotices → Onboarding → FerrisQueryClear → Calendar →
/// Compose → Settings → Waiting → GroupClear → InboxComposer.
pub fn resolve_escape(state: &EscapeState) -> EscapeTarget {
    if state.overlay.is_some() {
        return EscapeTarget::CloseOverlay;
    }
    // Modal dialogs take precedence over everything behind them.
    if state.confirm_dialog_open {
        return EscapeTarget::CloseConfirmDialog;
    }
    if state.add_account_open {
        return EscapeTarget::CloseAddAccount;
    }
    if state.report_problem_open {
        return EscapeTarget::CloseReportProblem;
    }
    if state.update_notices_open {
        return EscapeTarget::CloseUpdateNotices;
    }
    if state.onboarding_open {
        return EscapeTarget::OnboardingEscape;
    }
    if state.view == Some(View::Chat) && state.ferris_query {
        return EscapeTarget::FerrisQueryClear;
    }
    if state.view == Some(View::Calendar) {
        let cal = state.calendar;
        if cal.delete_target {
            return EscapeTarget::CalendarDeleteTarget;
        }
        if cal.quick {
            return EscapeTarget::CalendarQuickCreate;
        }
        if cal.editor {
            return EscapeTarget::CalendarEditor;
        }
        if cal.sel_key {
            return EscapeTarget::CalendarSelection;
        }
        return EscapeTarget::None;
    }
    if state.view == Some(View::Compose) {
        return EscapeTarget::ComposeEscape;
    }
    if state.view == Some(View::Settings) {
        if !state.typing {
            return EscapeTarget::SettingsBack;
        }
        return EscapeTarget::None;
    }
    if state.view == Some(View::Waiting) {
        return EscapeTarget::WaitingEscape;
    }
    if state.view == Some(View::Inbox) && state.group_picked {
        return EscapeTarget::GroupClear;
    }
    if state.composer.mode_active {
        return EscapeTarget::ComposerEscape;
    }
    if state.view == Some(View::Inbox)
        && !state.typing
        && state.composer.thread_open
        && state.composer.text_empty
    {
        return EscapeTarget::InboxComposerClose;
    }
    EscapeTarget::None
}

/// The number of account hotkeys (`ACCOUNT_HOTKEY_LIMIT`).
pub const ACCOUNT_HOTKEY_LIMIT: usize = 9;

/// The hotkey of the account at `index` (`1..=9`), if it has one.
pub fn account_hotkey_for_index(index: usize) -> Option<char> {
    (index < ACCOUNT_HOTKEY_LIMIT).then(|| char::from(b'1' + index as u8))
}

/// What an account hotkey press means (`accountFilterForHotkey`): `0` clears
/// the filter (all accounts), `1..=9` picks the nth account, any other key is
/// not an account hotkey at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountHotkey {
    /// `0` — all accounts (filter `null`).
    All,
    /// `1..=9` — the account at this index into the account list.
    Account(usize),
    /// Not an account hotkey.
    Other,
}

pub fn account_filter_for_hotkey(key: &str, account_count: usize) -> AccountHotkey {
    match key {
        "0" => AccountHotkey::All,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
            let index = key.as_bytes()[0] - b'1';
            if (index as usize) < account_count {
                AccountHotkey::Account(index as usize)
            } else {
                AccountHotkey::Other
            }
        }
        _ => AccountHotkey::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(view: View) -> EscapeState {
        EscapeState {
            view: Some(view),
            ..EscapeState::default()
        }
    }

    #[test]
    fn escape_cascade_precedence() {
        // Overlays beat everything below them.
        let mut s = state(View::Inbox);
        s.overlay = Some(Overlay::Palette);
        s.confirm_dialog_open = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseOverlay);
        s.overlay = None;
        s.confirm_dialog_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);

        // Modal dialogs take precedence over the view behind them — Esc never
        // acts on a view while a dialog is open.
        let mut s = state(View::Inbox);
        s.confirm_dialog_open = true;
        s.add_account_open = true;
        s.report_problem_open = true;
        s.update_notices_open = true;
        s.onboarding_open = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseConfirmDialog);
        s.confirm_dialog_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseAddAccount);
        s.add_account_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseReportProblem);
        s.report_problem_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseUpdateNotices);
        s.update_notices_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::OnboardingEscape);
        s.onboarding_open = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);

        // A dialog on top of any view beats that view's default Esc action.
        let mut s = state(View::Calendar);
        s.calendar.delete_target = true;
        s.add_account_open = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseAddAccount);
        let mut s = state(View::Compose);
        s.report_problem_open = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseReportProblem);
        let mut s = state(View::Settings);
        s.confirm_dialog_open = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::CloseConfirmDialog);

        // Ferris query clears before the view default.
        let mut s = state(View::Chat);
        s.ferris_query = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::FerrisQueryClear);
        s.ferris_query = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);

        // Calendar closes delete target → quick create → editor → selection.
        let mut s = state(View::Calendar);
        s.calendar = CalendarState {
            delete_target: true,
            quick: true,
            editor: true,
            sel_key: true,
        };
        assert_eq!(resolve_escape(&s), EscapeTarget::CalendarDeleteTarget);
        s.calendar.delete_target = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CalendarQuickCreate);
        s.calendar.quick = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CalendarEditor);
        s.calendar.editor = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::CalendarSelection);
        s.calendar.sel_key = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);

        // Compose files the draft; settings goes back only outside a field.
        assert_eq!(
            resolve_escape(&state(View::Compose)),
            EscapeTarget::ComposeEscape
        );
        assert_eq!(
            resolve_escape(&state(View::Settings)),
            EscapeTarget::SettingsBack
        );
        let mut s = state(View::Settings);
        s.typing = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);

        // Waiting aborts dictation; an active composer beats the empty-reply close.
        assert_eq!(
            resolve_escape(&state(View::Waiting)),
            EscapeTarget::WaitingEscape
        );
        let mut s = state(View::Inbox);
        s.composer = ComposerState {
            mode_active: true,
            thread_open: true,
            text_empty: true,
        };
        assert_eq!(resolve_escape(&s), EscapeTarget::ComposerEscape);
        // Picked mails go first, they are what the next key would act on.
        s.group_picked = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::GroupClear);
        s.group_picked = false;
        s.composer.mode_active = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::InboxComposerClose);
        // Typing inside the editor: the first Esc only blurs (handled there).
        s.typing = true;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);
        // A non-empty reply stays open.
        let mut s = state(View::Inbox);
        s.composer.thread_open = true;
        s.composer.text_empty = false;
        assert_eq!(resolve_escape(&s), EscapeTarget::None);
    }

    #[test]
    fn single_keys_off_suppresses_character_keys_only() {
        assert!(key_allowed("j", true));
        assert!(!key_allowed("j", false));
        assert!(!key_allowed("?", false));
        assert!(!key_allowed("1", false));
        // Esc, Enter, Backspace/Delete and arrows keep working (WCAG 2.1.4).
        for key in [
            "Escape",
            "Enter",
            "Backspace",
            "Delete",
            "ArrowDown",
            "ArrowUp",
        ] {
            assert!(key_allowed(key, false), "{key} must stay active");
        }
        assert!(is_character_key("j"));
        assert!(!is_character_key("Enter"));
        assert!(!is_character_key(""));
    }

    #[test]
    fn visible_chords_hide_single_keys_when_off() {
        let entry = ShortcutHelp {
            group: ShortcutGroup::Navigate,
            keys: &["/", "mod+k", "mod+f"],
            label: StringKey::HelpSearch,
        };
        assert_eq!(visible_chords(&entry, true), vec!["/", "mod+k", "mod+f"]);
        assert_eq!(visible_chords(&entry, false), vec!["mod+k", "mod+f"]);
        let esc = shortcut(
            ShortcutGroup::Write,
            &["escape"],
            StringKey::HelpLeaveEditor,
        );
        assert_eq!(visible_chords(&esc, false), vec!["escape"]);
        let only_single = ShortcutHelp {
            group: ShortcutGroup::Read,
            keys: &["j", "k"],
            label: StringKey::HelpMove,
        };
        assert!(visible_chords(&only_single, false).is_empty());
    }

    #[test]
    fn chord_formatting_matches_the_renderer() {
        assert_eq!(format_chord("mod+shift+a"), "⌘⇧A");
        assert_eq!(format_chord("R"), "⇧R");
        assert_eq!(format_chord("j"), "j");
        assert_eq!(format_chord("mod+enter"), "⌘↵");
        assert_eq!(format_chord("escape"), "Esc");
        assert_eq!(format_chord("backspace"), "⌫");
        assert_eq!(format_chord("mod+,"), "⌘,");
        assert_eq!(format_chord("?"), "?");
        assert_eq!(format_chord("space"), "Space");
        assert_eq!(format_chord("arrowleft"), "←");
    }

    #[test]
    fn shortcut_table_is_complete_and_consistent() {
        assert_eq!(ShortcutGroup::ALL.len(), 5);
        // Five shortcut groups.
        assert_eq!(SHORTCUTS.len(), 43);
        for group in ShortcutGroup::ALL {
            assert!(
                SHORTCUTS.iter().any(|e| e.group == group),
                "{group:?} must have entries"
            );
        }
        // Every mail action's keys in the table agree with MAIL_KEYS.
        for entry in SHORTCUTS.iter() {
            for chord in entry.keys {
                if !chord.contains('+') && chord.chars().count() == 1 {
                    // Single-character chords that are mail keys must exist there.
                    if let Some(binding) = mail_key_binding(chord) {
                        assert!(mail_keys_for(binding.action).contains(chord));
                    }
                }
            }
        }
        assert_eq!(
            mail_keys_for(MailKeyAction::Delete),
            vec!["Backspace", "Delete", "#"]
        );
        assert_eq!(mail_keys_for(MailKeyAction::Reply), vec!["r"]);
    }

    #[test]
    fn account_hotkeys_map_zero_to_all_and_digits_to_accounts() {
        assert_eq!(account_hotkey_for_index(0), Some('1'));
        assert_eq!(account_hotkey_for_index(8), Some('9'));
        assert_eq!(account_hotkey_for_index(9), None);
        assert_eq!(account_filter_for_hotkey("0", 3), AccountHotkey::All);
        assert_eq!(account_filter_for_hotkey("1", 3), AccountHotkey::Account(0));
        assert_eq!(account_filter_for_hotkey("3", 3), AccountHotkey::Account(2));
        // A digit beyond the account list is not a filter.
        assert_eq!(account_filter_for_hotkey("4", 3), AccountHotkey::Other);
        assert_eq!(account_filter_for_hotkey("j", 3), AccountHotkey::Other);
        assert_eq!(account_filter_for_hotkey("10", 3), AccountHotkey::Other);
    }
}
