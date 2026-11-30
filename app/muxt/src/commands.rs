use gpui::Action;

/// Severity used to keep destructive commands out of ordinary controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DangerLevel {
    Safe,
    Caution,
    Destructive,
}

/// Runtime precondition shared by every command invocation surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AvailabilityRequirement {
    Always,
    Pane,
    Session,
    Selection,
    Link,
    MultiplePanes,
    PreviousTab,
    NextTab,
    MultipleTabs,
    SearchResults,
    ClosedTab,
    Persistence,
    SavedWorkspace,
}

/// Native and in-app menu containing a command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandMenu {
    Application,
    File,
    Edit,
    View,
    Terminal,
    Workspace,
    Window,
    Help,
}

impl CommandMenu {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Application => "Application",
            Self::File => "File",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Terminal => "Terminal",
            Self::Workspace => "Workspace",
            Self::Window => "Window",
            Self::Help => "Help",
        }
    }
}

/// Stable command metadata shared by menus, keymaps, and the palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommandMetadata {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    pub keywords: &'static [&'static str],
    pub danger: DangerLevel,
}

/// A stable workspace command shared by every invocation surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceCommand {
    ShowPalette,
    NewTerminal,
    NewWindow,
    ClosePane,
    DuplicateTab,
    CloseOtherTabs,
    CloseTabsRight,
    TogglePinTab,
    RenameTab,
    Copy,
    Paste,
    SelectAll,
    ClearSelection,
    ClearTerminal,
    SearchSelection,
    OpenSelectedLink,
    CopySelectedLink,
    SplitRight,
    SplitDown,
    FocusPreviousPane,
    FocusNextPane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    BalancePanes,
    MoveTabLeft,
    MoveTabRight,
    MoveTabToPreviousPane,
    MoveTabToNextPane,
    TogglePaneZoom,
    ToggleNavigator,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    RestartTerminal,
    TerminateTerminal,
    ForceCloseTerminal,
    SaveWorkspace,
    RestoreWorkspace,
    ResetWorkspace,
    Search,
    SearchNext,
    SearchPrevious,
    ToggleSearchCaseSensitive,
    ToggleSearchWholeWord,
    ToggleSearchRegex,
    ToggleSearchSelectionOnly,
    ToggleSearchCommandOutput,
    ScrollToBottom,
    PreviousCommand,
    NextCommand,
    OpenSsh,
    OpenSftp,
    OpenLocalFiles,
    QuickConnectSsh,
    QuickConnectSftp,
    OpenSshConfig,
    CreateTmuxSession,
    OpenProjectDirectory,
    CreateNamedWorkspace,
    RenameNamedWorkspace,
    DuplicateNamedWorkspace,
    ExportWorkspace,
    ImportWorkspace,
    RecoverWorkspace,
    ReopenClosedTab,
    ShowSettings,
    ExportSettings,
    ImportSettings,
    ShowDiagnostics,
    ShowAbout,
    ShowKeyboardShortcuts,
    OpenDocumentation,
    ReportIssue,
    HideApplication,
    HideOtherApplications,
    MinimizeWindow,
    ToggleFullScreen,
    CloseWindow,
    Quit,
}

impl WorkspaceCommand {
    pub const ALL: [Self; 85] = [
        Self::ShowPalette,
        Self::NewTerminal,
        Self::NewWindow,
        Self::ClosePane,
        Self::DuplicateTab,
        Self::CloseOtherTabs,
        Self::CloseTabsRight,
        Self::TogglePinTab,
        Self::RenameTab,
        Self::Copy,
        Self::Paste,
        Self::SelectAll,
        Self::ClearSelection,
        Self::ClearTerminal,
        Self::SearchSelection,
        Self::OpenSelectedLink,
        Self::CopySelectedLink,
        Self::SplitRight,
        Self::SplitDown,
        Self::FocusPreviousPane,
        Self::FocusNextPane,
        Self::FocusPaneLeft,
        Self::FocusPaneRight,
        Self::FocusPaneUp,
        Self::FocusPaneDown,
        Self::ResizePaneLeft,
        Self::ResizePaneRight,
        Self::ResizePaneUp,
        Self::ResizePaneDown,
        Self::BalancePanes,
        Self::MoveTabLeft,
        Self::MoveTabRight,
        Self::MoveTabToPreviousPane,
        Self::MoveTabToNextPane,
        Self::TogglePaneZoom,
        Self::ToggleNavigator,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ResetZoom,
        Self::RestartTerminal,
        Self::TerminateTerminal,
        Self::ForceCloseTerminal,
        Self::SaveWorkspace,
        Self::RestoreWorkspace,
        Self::ResetWorkspace,
        Self::Search,
        Self::SearchNext,
        Self::SearchPrevious,
        Self::ToggleSearchCaseSensitive,
        Self::ToggleSearchWholeWord,
        Self::ToggleSearchRegex,
        Self::ToggleSearchSelectionOnly,
        Self::ToggleSearchCommandOutput,
        Self::ScrollToBottom,
        Self::PreviousCommand,
        Self::NextCommand,
        Self::OpenSsh,
        Self::OpenSftp,
        Self::OpenLocalFiles,
        Self::QuickConnectSsh,
        Self::QuickConnectSftp,
        Self::OpenSshConfig,
        Self::CreateTmuxSession,
        Self::OpenProjectDirectory,
        Self::CreateNamedWorkspace,
        Self::RenameNamedWorkspace,
        Self::DuplicateNamedWorkspace,
        Self::ExportWorkspace,
        Self::ImportWorkspace,
        Self::RecoverWorkspace,
        Self::ReopenClosedTab,
        Self::ShowSettings,
        Self::ExportSettings,
        Self::ImportSettings,
        Self::ShowDiagnostics,
        Self::ShowAbout,
        Self::ShowKeyboardShortcuts,
        Self::OpenDocumentation,
        Self::ReportIssue,
        Self::HideApplication,
        Self::HideOtherApplications,
        Self::MinimizeWindow,
        Self::ToggleFullScreen,
        Self::CloseWindow,
        Self::Quit,
    ];

    pub const fn metadata(self) -> CommandMetadata {
        use DangerLevel::{Caution, Destructive, Safe};
        match self {
            Self::ShowPalette => meta(
                "workspace.show_palette",
                "Command Palette",
                "Search and run any muxt command",
                "View",
                &["commands", "launcher"],
                Safe,
            ),
            Self::NewTerminal => meta(
                "terminal.new",
                "New Terminal",
                "Open a local shell tab",
                "File",
                &["shell", "tab"],
                Safe,
            ),
            Self::NewWindow => meta(
                "window.new",
                "New Window",
                "Open an independent terminal workspace window",
                "File",
                &["workspace", "window"],
                Safe,
            ),
            Self::ClosePane => meta(
                "terminal.close",
                "Close Tab",
                "Close the active terminal tab",
                "File",
                &["pane", "tab"],
                Caution,
            ),
            Self::DuplicateTab => meta(
                "terminal.duplicate_tab",
                "Duplicate Tab",
                "Open another terminal with the active tab profile and directory",
                "Terminal",
                &["tab", "clone", "copy"],
                Safe,
            ),
            Self::CloseOtherTabs => meta(
                "terminal.close_others",
                "Close Other Tabs",
                "Close every unpinned tab except the active tab",
                "Terminal",
                &["tab", "close", "cleanup"],
                Caution,
            ),
            Self::CloseTabsRight => meta(
                "terminal.close_right",
                "Close Tabs to the Right",
                "Close unpinned tabs to the right of the active tab",
                "Terminal",
                &["tab", "close", "right"],
                Caution,
            ),
            Self::TogglePinTab => meta(
                "terminal.toggle_pin",
                "Pin or Unpin Tab",
                "Toggle protection of the active tab",
                "Terminal",
                &["tab", "pin", "protect"],
                Safe,
            ),
            Self::RenameTab => meta(
                "terminal.rename_tab",
                "Rename Tab",
                "Set a custom title for the active tab",
                "Terminal",
                &["tab", "title", "label"],
                Safe,
            ),
            Self::Copy => meta(
                "terminal.copy",
                "Copy",
                "Copy the terminal selection",
                "Edit",
                &["clipboard", "selection"],
                Safe,
            ),
            Self::Paste => meta(
                "terminal.paste",
                "Paste",
                "Paste clipboard text into the active terminal",
                "Edit",
                &["clipboard", "input"],
                Caution,
            ),
            Self::SelectAll => meta(
                "terminal.select_all",
                "Select All",
                "Select all visible terminal text",
                "Edit",
                &["selection"],
                Safe,
            ),
            Self::ClearSelection => meta(
                "terminal.clear_selection",
                "Clear Selection",
                "Clear the terminal selection",
                "Edit",
                &["selection"],
                Safe,
            ),
            Self::ClearTerminal => meta(
                "terminal.clear",
                "Clear Terminal",
                "Request a standard terminal screen clear",
                "Edit",
                &["screen", "reset", "clean"],
                Safe,
            ),
            Self::SearchSelection => meta(
                "terminal.search_selection",
                "Find Selection",
                "Find the selected text in terminal history",
                "Edit",
                &["search", "find", "selection"],
                Safe,
            ),
            Self::OpenSelectedLink => meta(
                "terminal.open_selected_link",
                "Open Selected Link",
                "Open a selected HTTP or HTTPS URL",
                "Edit",
                &["url", "browser", "link"],
                Caution,
            ),
            Self::CopySelectedLink => meta(
                "terminal.copy_selected_link",
                "Copy Selected Link",
                "Copy a validated selected HTTP or HTTPS URL",
                "Edit",
                &["url", "clipboard", "link"],
                Safe,
            ),
            Self::SplitRight => meta(
                "terminal.split_right",
                "Split Right",
                "Create a terminal pane on the right",
                "Terminal",
                &["pane", "horizontal"],
                Safe,
            ),
            Self::SplitDown => meta(
                "terminal.split_down",
                "Split Down",
                "Create a terminal pane below",
                "Terminal",
                &["pane", "vertical"],
                Safe,
            ),
            Self::FocusPreviousPane => meta(
                "terminal.focus_previous",
                "Focus Previous Pane",
                "Focus the previous terminal pane",
                "Terminal",
                &["navigate", "focus"],
                Safe,
            ),
            Self::FocusNextPane => meta(
                "terminal.focus_next",
                "Focus Next Pane",
                "Focus the next terminal pane",
                "Terminal",
                &["navigate", "focus"],
                Safe,
            ),
            Self::FocusPaneLeft => meta(
                "terminal.focus_left",
                "Focus Pane Left",
                "Focus the nearest pane across the left boundary",
                "Terminal",
                &["pane", "navigate", "focus", "left"],
                Safe,
            ),
            Self::FocusPaneRight => meta(
                "terminal.focus_right",
                "Focus Pane Right",
                "Focus the nearest pane across the right boundary",
                "Terminal",
                &["pane", "navigate", "focus", "right"],
                Safe,
            ),
            Self::FocusPaneUp => meta(
                "terminal.focus_up",
                "Focus Pane Up",
                "Focus the nearest pane across the upper boundary",
                "Terminal",
                &["pane", "navigate", "focus", "up"],
                Safe,
            ),
            Self::FocusPaneDown => meta(
                "terminal.focus_down",
                "Focus Pane Down",
                "Focus the nearest pane across the lower boundary",
                "Terminal",
                &["pane", "navigate", "focus", "down"],
                Safe,
            ),
            Self::ResizePaneLeft => meta(
                "terminal.resize_left",
                "Move Splitter Left",
                "Move the nearest horizontal pane boundary left",
                "Terminal",
                &["pane", "resize", "splitter", "left"],
                Safe,
            ),
            Self::ResizePaneRight => meta(
                "terminal.resize_right",
                "Move Splitter Right",
                "Move the nearest horizontal pane boundary right",
                "Terminal",
                &["pane", "resize", "splitter", "right"],
                Safe,
            ),
            Self::ResizePaneUp => meta(
                "terminal.resize_up",
                "Move Splitter Up",
                "Move the nearest vertical pane boundary up",
                "Terminal",
                &["pane", "resize", "splitter", "up"],
                Safe,
            ),
            Self::ResizePaneDown => meta(
                "terminal.resize_down",
                "Move Splitter Down",
                "Move the nearest vertical pane boundary down",
                "Terminal",
                &["pane", "resize", "splitter", "down"],
                Safe,
            ),
            Self::BalancePanes => meta(
                "terminal.balance_panes",
                "Balance Panes",
                "Reset every split to equal sizes",
                "Terminal",
                &["pane", "split", "equal", "layout"],
                Safe,
            ),
            Self::MoveTabLeft => meta(
                "terminal.move_tab_left",
                "Move Tab Left",
                "Move the active tab left",
                "Terminal",
                &["tab", "reorder"],
                Safe,
            ),
            Self::MoveTabRight => meta(
                "terminal.move_tab_right",
                "Move Tab Right",
                "Move the active tab right",
                "Terminal",
                &["tab", "reorder"],
                Safe,
            ),
            Self::MoveTabToPreviousPane => meta(
                "terminal.move_tab_previous_pane",
                "Move Tab to Previous Pane",
                "Move the active tab to the previous pane stack",
                "Terminal",
                &["tab", "pane", "stack", "move", "previous"],
                Safe,
            ),
            Self::MoveTabToNextPane => meta(
                "terminal.move_tab_next_pane",
                "Move Tab to Next Pane",
                "Move the active tab to the next pane stack",
                "Terminal",
                &["tab", "pane", "stack", "move", "next"],
                Safe,
            ),
            Self::TogglePaneZoom => meta(
                "terminal.toggle_pane_zoom",
                "Zoom Active Pane",
                "Toggle distraction-free active-pane zoom",
                "View",
                &["maximize", "pane"],
                Safe,
            ),
            Self::ToggleNavigator => meta(
                "workspace.toggle_navigator",
                "Toggle Navigator",
                "Show or hide the session navigator",
                "View",
                &["sidebar", "sessions"],
                Safe,
            ),
            Self::ZoomIn => meta(
                "terminal.zoom_in",
                "Increase Font Size",
                "Increase terminal font size",
                "View",
                &["font", "text"],
                Safe,
            ),
            Self::ZoomOut => meta(
                "terminal.zoom_out",
                "Decrease Font Size",
                "Decrease terminal font size",
                "View",
                &["font", "text"],
                Safe,
            ),
            Self::ResetZoom => meta(
                "terminal.reset_zoom",
                "Reset Font Size",
                "Restore the default terminal font size",
                "View",
                &["font", "text"],
                Safe,
            ),
            Self::RestartTerminal => meta(
                "terminal.restart",
                "Restart Terminal",
                "Restart the active terminal process",
                "Terminal",
                &["process", "shell"],
                Caution,
            ),
            Self::TerminateTerminal => meta(
                "terminal.terminate",
                "Terminate Process",
                "Request a graceful process shutdown",
                "Terminal",
                &["process", "stop"],
                Caution,
            ),
            Self::ForceCloseTerminal => meta(
                "terminal.force_close",
                "Force Close Process",
                "Immediately terminate the active process",
                "Terminal",
                &["kill", "process"],
                Destructive,
            ),
            Self::SaveWorkspace => meta(
                "workspace.save",
                "Save Workspace",
                "Persist the current layout immediately",
                "Workspace",
                &["layout", "snapshot"],
                Safe,
            ),
            Self::RestoreWorkspace => meta(
                "workspace.restore",
                "Restore Workspace",
                "Restore the last saved layout",
                "Workspace",
                &["layout", "snapshot"],
                Caution,
            ),
            Self::ResetWorkspace => meta(
                "workspace.reset",
                "Reset Workspace",
                "Replace the workspace with one terminal",
                "Workspace",
                &["clear", "layout"],
                Destructive,
            ),
            Self::Search => meta(
                "terminal.search",
                "Find",
                "Find text across terminal history",
                "View",
                &["search", "history"],
                Safe,
            ),
            Self::SearchNext => meta(
                "terminal.search_next",
                "Find Next",
                "Select the next search result",
                "View",
                &["search", "next"],
                Safe,
            ),
            Self::SearchPrevious => meta(
                "terminal.search_previous",
                "Find Previous",
                "Select the previous search result",
                "View",
                &["search", "previous"],
                Safe,
            ),
            Self::ToggleSearchCaseSensitive => meta(
                "terminal.search_case_sensitive",
                "Match Case",
                "Toggle case-sensitive terminal search",
                "View",
                &["search", "case", "Aa"],
                Safe,
            ),
            Self::ToggleSearchWholeWord => meta(
                "terminal.search_whole_word",
                "Match Whole Word",
                "Toggle whole-word terminal search",
                "View",
                &["search", "word", "boundary"],
                Safe,
            ),
            Self::ToggleSearchRegex => meta(
                "terminal.search_regex",
                "Use Regular Expression",
                "Toggle regular-expression terminal search",
                "View",
                &["search", "regex", "pattern"],
                Safe,
            ),
            Self::ToggleSearchSelectionOnly => meta(
                "terminal.search_selection_only",
                "Search Selection Only",
                "Restrict terminal search to the active selection",
                "View",
                &["search", "selection", "range"],
                Safe,
            ),
            Self::ToggleSearchCommandOutput => meta(
                "terminal.search_command_output",
                "Search Command Output",
                "Restrict search to OSC 133 command-output regions",
                "View",
                &["search", "command", "output", "shell integration"],
                Safe,
            ),
            Self::ScrollToBottom => meta(
                "terminal.scroll_to_bottom",
                "Jump to Latest Output",
                "Return to the live terminal without sending input to the process",
                "Terminal",
                &["scroll", "bottom", "latest", "output", "live"],
                Safe,
            ),
            Self::PreviousCommand => meta(
                "terminal.previous_command",
                "Previous Command",
                "Reveal the previous OSC 133 command-output region",
                "Terminal",
                &["shell", "prompt", "previous", "output"],
                Safe,
            ),
            Self::NextCommand => meta(
                "terminal.next_command",
                "Next Command",
                "Reveal the next OSC 133 command-output region",
                "Terminal",
                &["shell", "prompt", "next", "output"],
                Safe,
            ),
            Self::OpenSsh => meta(
                "remote.ssh",
                "Open SSH",
                "Choose an OpenSSH host profile",
                "File",
                &["remote", "host"],
                Safe,
            ),
            Self::OpenLocalFiles => meta(
                "files.open",
                "Open File Explorer",
                "Browse and manage local files in the terminal workspace",
                "File",
                &["files", "explorer", "finder", "folders", "local"],
                Safe,
            ),
            Self::OpenSftp => meta(
                "remote.sftp",
                "Open SFTP",
                "Choose an SFTP host profile",
                "File",
                &["remote", "files"],
                Safe,
            ),
            Self::QuickConnectSsh => meta(
                "remote.quick_connect_ssh",
                "Quick Connect SSH",
                "Connect to an explicit user, host, and port with OpenSSH",
                "File",
                &["ssh", "remote", "host", "connect"],
                Safe,
            ),
            Self::QuickConnectSftp => meta(
                "remote.quick_connect_sftp",
                "Quick Connect SFTP",
                "Open an explicit SFTP destination with OpenSSH",
                "File",
                &["sftp", "files", "remote", "connect"],
                Safe,
            ),
            Self::OpenSshConfig => meta(
                "remote.open_ssh_config",
                "Open SSH Config",
                "Open the authoritative OpenSSH user configuration",
                "File",
                &["ssh", "config", "edit", "profiles"],
                Safe,
            ),
            Self::CreateTmuxSession => meta(
                "terminal.tmux_create",
                "Create tmux Session",
                "Create and attach to a named tmux session",
                "Terminal",
                &["tmux", "new", "session", "attach"],
                Safe,
            ),
            Self::OpenProjectDirectory => meta(
                "workspace.open_project_directory",
                "Open Project Directory",
                "Open a project directory in an independently persisted window",
                "Workspace",
                &["workspace", "project", "folder", "directory"],
                Safe,
            ),
            Self::CreateNamedWorkspace => meta(
                "workspace.create_named",
                "Create Named Workspace",
                "Save the current layout as a named workspace",
                "Workspace",
                &["workspace", "new", "name", "save"],
                Safe,
            ),
            Self::RenameNamedWorkspace => meta(
                "workspace.rename_named",
                "Rename Workspace",
                "Rename the active named workspace",
                "Workspace",
                &["workspace", "rename", "name"],
                Safe,
            ),
            Self::DuplicateNamedWorkspace => meta(
                "workspace.duplicate_named",
                "Duplicate Workspace",
                "Duplicate the active workspace snapshot",
                "Workspace",
                &["workspace", "duplicate", "copy"],
                Safe,
            ),
            Self::ExportWorkspace => meta(
                "workspace.export",
                "Export Workspace",
                "Copy a validated workspace snapshot to the clipboard",
                "Workspace",
                &["workspace", "export", "backup", "clipboard"],
                Safe,
            ),
            Self::ImportWorkspace => meta(
                "workspace.import",
                "Import Workspace",
                "Import a validated workspace snapshot from the clipboard",
                "Workspace",
                &["workspace", "import", "restore", "clipboard"],
                Caution,
            ),
            Self::RecoverWorkspace => meta(
                "workspace.recover",
                "Recover Workspace Backup",
                "Restore the active workspace from its last atomic backup",
                "Workspace",
                &["workspace", "recover", "backup", "repair"],
                Caution,
            ),
            Self::ReopenClosedTab => meta(
                "terminal.reopen_closed",
                "Reopen Closed Tab",
                "Reopen the most recently closed terminal",
                "File",
                &["undo", "tab"],
                Safe,
            ),
            Self::ShowSettings => meta(
                "app.settings",
                "Settings",
                "Show the settings path and guidance",
                "Application",
                &["preferences", "configuration"],
                Safe,
            ),
            Self::ExportSettings => meta(
                "settings.export",
                "Export Settings",
                "Copy versioned settings without private-key paths",
                "Application",
                &["preferences", "backup", "copy"],
                Safe,
            ),
            Self::ImportSettings => meta(
                "settings.import",
                "Import Settings",
                "Validate and import versioned settings from the clipboard",
                "Application",
                &["preferences", "restore", "clipboard"],
                Caution,
            ),
            Self::ShowDiagnostics => meta(
                "app.diagnostics",
                "Diagnostics",
                "Show platform and configuration diagnostics",
                "Help",
                &["support", "debug"],
                Safe,
            ),
            Self::ShowAbout => meta(
                "app.about",
                "About muxt",
                "Show muxt version and product information",
                "Application",
                &["version", "license"],
                Safe,
            ),
            Self::ShowKeyboardShortcuts => meta(
                "help.keyboard_shortcuts",
                "Keyboard Shortcuts",
                "Show the configured command key bindings",
                "Help",
                &["keys", "bindings", "commands"],
                Safe,
            ),
            Self::OpenDocumentation => meta(
                "help.documentation",
                "Documentation",
                "Open the muxt documentation",
                "Help",
                &["guide", "readme", "support"],
                Safe,
            ),
            Self::ReportIssue => meta(
                "help.report_issue",
                "Report Issue",
                "Open the muxt issue tracker",
                "Help",
                &["bug", "feedback", "support"],
                Safe,
            ),
            Self::HideApplication => meta(
                "app.hide",
                "Hide muxt",
                "Hide the application",
                "Application",
                &["window"],
                Safe,
            ),
            Self::HideOtherApplications => meta(
                "app.hide_others",
                "Hide Others",
                "Hide other applications",
                "Application",
                &["window", "focus"],
                Safe,
            ),
            Self::MinimizeWindow => meta(
                "window.minimize",
                "Minimize",
                "Minimize the active window",
                "Window",
                &["window", "dock", "taskbar"],
                Safe,
            ),
            Self::ToggleFullScreen => meta(
                "window.toggle_full_screen",
                "Toggle Full Screen",
                "Enter or leave full-screen mode",
                "View",
                &["window", "fullscreen", "display"],
                Safe,
            ),
            Self::CloseWindow => meta(
                "window.close",
                "Close Window",
                "Save the workspace and close this window",
                "File",
                &["window", "close"],
                Caution,
            ),
            Self::Quit => meta(
                "app.quit",
                "Quit muxt",
                "Save the workspace and quit muxt",
                "Application",
                &["exit", "close"],
                Caution,
            ),
        }
    }

    pub const fn id(self) -> &'static str {
        self.metadata().id
    }
    pub const fn title(self) -> &'static str {
        self.metadata().title
    }
    pub const fn description(self) -> &'static str {
        self.metadata().description
    }

    /// Returns the menu placement shared by native and fallback menu surfaces.
    pub const fn menu(self) -> CommandMenu {
        use CommandMenu::*;
        match self {
            Self::ShowSettings
            | Self::ExportSettings
            | Self::ImportSettings
            | Self::ShowAbout
            | Self::HideApplication
            | Self::HideOtherApplications
            | Self::Quit => Application,
            Self::NewTerminal
            | Self::NewWindow
            | Self::ClosePane
            | Self::OpenSsh
            | Self::OpenSftp
            | Self::OpenLocalFiles
            | Self::QuickConnectSsh
            | Self::QuickConnectSftp
            | Self::OpenSshConfig
            | Self::ReopenClosedTab
            | Self::CloseWindow => File,
            Self::Copy
            | Self::Paste
            | Self::SelectAll
            | Self::ClearSelection
            | Self::ClearTerminal
            | Self::SearchSelection
            | Self::OpenSelectedLink
            | Self::CopySelectedLink => Edit,
            Self::ShowPalette
            | Self::TogglePaneZoom
            | Self::ToggleNavigator
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ResetZoom
            | Self::Search
            | Self::SearchNext
            | Self::SearchPrevious
            | Self::ToggleSearchCaseSensitive
            | Self::ToggleSearchWholeWord
            | Self::ToggleSearchRegex
            | Self::ToggleSearchSelectionOnly
            | Self::ToggleSearchCommandOutput
            | Self::ToggleFullScreen => View,
            Self::SaveWorkspace
            | Self::RestoreWorkspace
            | Self::ResetWorkspace
            | Self::OpenProjectDirectory
            | Self::CreateNamedWorkspace
            | Self::RenameNamedWorkspace
            | Self::DuplicateNamedWorkspace
            | Self::ExportWorkspace
            | Self::ImportWorkspace
            | Self::RecoverWorkspace => Workspace,
            Self::MinimizeWindow => Window,
            Self::ShowDiagnostics
            | Self::ShowKeyboardShortcuts
            | Self::OpenDocumentation
            | Self::ReportIssue => Help,
            _ => Terminal,
        }
    }

    /// Returns the runtime precondition used by menus, key bindings, and palette items.
    pub const fn availability(self) -> AvailabilityRequirement {
        use AvailabilityRequirement::*;
        match self {
            Self::OpenLocalFiles
            | Self::ShowPalette
            | Self::NewTerminal
            | Self::NewWindow
            | Self::QuickConnectSsh
            | Self::QuickConnectSftp
            | Self::OpenSsh
            | Self::OpenSftp
            | Self::OpenSshConfig
            | Self::OpenProjectDirectory
            | Self::CreateNamedWorkspace
            | Self::ToggleNavigator
            | Self::ShowSettings
            | Self::ShowDiagnostics
            | Self::ShowAbout
            | Self::ToggleFullScreen
            | Self::CloseWindow
            | Self::ShowKeyboardShortcuts
            | Self::OpenDocumentation
            | Self::ReportIssue
            | Self::HideApplication
            | Self::HideOtherApplications
            | Self::MinimizeWindow
            | Self::Quit => Always,
            Self::CreateTmuxSession => Pane,
            Self::SaveWorkspace => Persistence,
            Self::RestoreWorkspace => SavedWorkspace,
            Self::ReopenClosedTab => ClosedTab,
            Self::Copy | Self::ClearSelection | Self::SearchSelection => Selection,
            Self::OpenSelectedLink | Self::CopySelectedLink => Link,
            Self::SearchNext | Self::SearchPrevious => SearchResults,
            Self::FocusPreviousPane
            | Self::FocusNextPane
            | Self::FocusPaneLeft
            | Self::FocusPaneRight
            | Self::FocusPaneUp
            | Self::FocusPaneDown
            | Self::ResizePaneLeft
            | Self::ResizePaneRight
            | Self::ResizePaneUp
            | Self::ResizePaneDown
            | Self::BalancePanes
            | Self::MoveTabToPreviousPane
            | Self::MoveTabToNextPane => MultiplePanes,
            Self::MoveTabLeft => PreviousTab,
            Self::MoveTabRight | Self::CloseTabsRight => NextTab,
            Self::CloseOtherTabs => MultipleTabs,
            Self::RestartTerminal | Self::TerminateTerminal | Self::ForceCloseTerminal => Session,
            _ => Pane,
        }
    }

    /// Returns the platform-aware default binding for this command.
    pub const fn default_binding(self) -> Option<&'static str> {
        match self {
            Self::OpenLocalFiles => Some("secondary-shift-e"),
            Self::ShowPalette => Some("secondary-shift-p"),
            Self::NewTerminal => Some("secondary-shift-t"),
            Self::NewWindow => Some("secondary-shift-n"),
            Self::ClosePane => Some("secondary-shift-w"),
            Self::Copy if cfg!(target_os = "linux") => Some("secondary-shift-c"),
            Self::Copy => Some("secondary-c"),
            Self::Paste if cfg!(target_os = "linux") => Some("secondary-shift-v"),
            Self::Paste => Some("secondary-v"),
            Self::SelectAll => Some("secondary-shift-a"),
            Self::SplitRight => Some("secondary-alt-right"),
            Self::SplitDown => Some("secondary-alt-down"),
            Self::FocusPreviousPane => Some("secondary-shift-left"),
            Self::FocusNextPane => Some("secondary-shift-right"),
            Self::FocusPaneLeft if cfg!(target_os = "macos") => Some("secondary-ctrl-shift-left"),
            Self::FocusPaneRight if cfg!(target_os = "macos") => Some("secondary-ctrl-shift-right"),
            Self::FocusPaneUp if cfg!(target_os = "macos") => Some("secondary-ctrl-shift-up"),
            Self::FocusPaneDown if cfg!(target_os = "macos") => Some("secondary-ctrl-shift-down"),
            Self::FocusPaneLeft => Some("alt-shift-left"),
            Self::FocusPaneRight => Some("alt-shift-right"),
            Self::FocusPaneUp => Some("alt-shift-up"),
            Self::FocusPaneDown => Some("alt-shift-down"),
            Self::ResizePaneLeft => Some("secondary-alt-shift-left"),
            Self::ResizePaneRight => Some("secondary-alt-shift-right"),
            Self::ResizePaneUp => Some("secondary-alt-shift-up"),
            Self::ResizePaneDown => Some("secondary-alt-shift-down"),
            Self::MoveTabToPreviousPane if cfg!(target_os = "macos") => {
                Some("secondary-ctrl-alt-left")
            }
            Self::MoveTabToNextPane if cfg!(target_os = "macos") => {
                Some("secondary-ctrl-alt-right")
            }
            Self::MoveTabToPreviousPane => Some("ctrl-alt-pageup"),
            Self::MoveTabToNextPane => Some("ctrl-alt-pagedown"),
            Self::ToggleNavigator => Some("secondary-shift-b"),
            Self::ZoomIn => Some("secondary-="),
            Self::ZoomOut => Some("secondary--"),
            Self::ResetZoom => Some("secondary-0"),
            Self::RestartTerminal => Some("secondary-alt-r"),
            Self::SaveWorkspace => Some("secondary-shift-s"),
            Self::Search => Some("secondary-shift-f"),
            Self::SearchNext => Some("f3"),
            Self::SearchPrevious => Some("shift-f3"),
            Self::ScrollToBottom => Some("secondary-end"),
            Self::PreviousCommand => Some("secondary-up"),
            Self::NextCommand => Some("secondary-down"),
            Self::ReopenClosedTab => Some("secondary-shift-r"),
            Self::ToggleFullScreen => {
                if cfg!(target_os = "macos") {
                    Some("ctrl-super-f")
                } else {
                    Some("f11")
                }
            }
            Self::HideApplication if cfg!(target_os = "macos") => Some("secondary-h"),
            Self::HideOtherApplications if cfg!(target_os = "macos") => Some("secondary-alt-h"),
            Self::MinimizeWindow if cfg!(target_os = "macos") => Some("secondary-m"),
            Self::Quit if cfg!(target_os = "macos") => Some("secondary-q"),
            Self::CloseWindow => Some("secondary-w"),
            _ => None,
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.id() == id)
    }
}

const fn meta(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    category: &'static str,
    keywords: &'static [&'static str],
    danger: DangerLevel,
) -> CommandMetadata {
    CommandMetadata {
        id,
        title,
        description,
        category,
        keywords,
        danger,
    }
}

/// GPUI action used by dynamically loaded key bindings.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct InvokeCommand {
    pub command: String,
}

/// Delivers a terminal-search query from the GUIC text field.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct SearchQueryChanged {
    pub query: String,
}

/// Delivers a tab-title edit from the rename field.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct RenameQueryChanged {
    pub query: String,
}

/// Delivers a validated quick-connect destination from the remote dialog.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct RemoteQueryChanged {
    pub query: String,
}

/// Delivers the Settings section filter.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct SettingsQueryChanged {
    pub query: String,
}

/// Delivers a named-workspace label from its dialog.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct WorkspaceNameChanged {
    pub query: String,
}

/// Delivers a directory name or rename target from the SFTP browser dialog.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct SftpQueryChanged {
    pub query: String,
}

/// Delivers the optional session-navigator filter.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct NavigatorQueryChanged {
    pub query: String,
}

/// Applies a typed Settings operation, optionally targeting a profile id.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct ApplySetting {
    pub operation: String,
    pub target: String,
}

/// Dismisses the command palette without invoking a command.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = muxt, no_json)]
pub struct DismissPalette;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_ids_are_unique_and_roundtrip() {
        let mut ids = std::collections::HashSet::new();
        let mut bindings = std::collections::HashSet::new();
        for command in WorkspaceCommand::ALL {
            assert!(ids.insert(command.id()));
            assert_eq!(WorkspaceCommand::from_id(command.id()), Some(command));
            assert!(!command.metadata().category.is_empty());
            assert_eq!(command.metadata().category, command.menu().title());
            if let Some(binding) = command.default_binding() {
                let key = gpui::Keystroke::parse(binding).expect("valid default shortcut");
                assert!(
                    bindings.insert(key),
                    "duplicate shortcut for {}",
                    command.id()
                );
            }
        }
    }
}
