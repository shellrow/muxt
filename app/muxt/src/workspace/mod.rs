//! Shared state and event types for the terminal workspace.
//!
//! Feature modules implement operations on `TerminalWorkspace` and keep their
//! helpers private unless a sibling module or workspace test needs them.

mod bindings;
mod clipboard;
mod dialogs;
mod dispatch;
mod dock;
mod header;
mod initialization;
mod layout;
mod local_ui;
mod menus;
mod navigator;
mod panes;
mod preferences;
mod projects;
mod remote;
mod remote_profiles;
mod render;
mod search;
mod settings_ui;
mod sftp_browser;
mod sftp_transfers;
mod sftp_ui;
mod shell;
mod snapshots;
mod tabs;
mod terminal_io;
#[cfg(test)]
mod tests;
mod toolbar;
mod windows;
mod workspace_storage;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseMoveEvent, ParentElement as _, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, WindowBounds,
    canvas, div, px, relative, rgb, size,
};
use guic::core::{AccessibilityElementExt as _, AccessibilityProps, Role};
use guic::prelude::{
    Button, CommandPalette, ComponentSize, Dialog, DockAxis, DockCommand, DockDragPayload,
    DockDropTarget, DockDropZone, DockLayout, DockNode, DockSplitResize, DockTab, DockTabSelection,
    DockTabs, Label, Menu as GuicMenu, MenuItem as GuicMenuItem, TextInput,
};
use guic::tokens::ThemeContextExt as _;
use muxt_terminal::{
    LocalPtySession, SharedTerminalModel, Terminal, TerminalCursorStyle, TerminalGridSize,
    TerminalInputState, TerminalLinkModifier, TerminalModel, TerminalSearchMatch,
    TerminalSearchOptions, TerminalSelection, TerminalShellProfile, TerminalTabStatus,
    TerminalTransport as _, discover_shell_profiles,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use crate::commands::{ApplySetting, DismissPalette, InvokeCommand, WorkspaceCommand};
use crate::diagnostics::{DiagnosticLevel, DiagnosticLogger};
use crate::quick_connect::{assign_unique_profile_id, quick_connect_profile};
use crate::settings::{
    AppSettings, BellBehavior, CursorPreference, NamedWorkspace, ReconnectPolicy, SshProfile,
    TaskProfile, ThemePreference, platform_home_directory,
};
use crate::sftp::{RemotePath, SftpBrowserState, SftpOperation};
use crate::{local_files, local_history, sftp, sftp_explorer, storage};

pub(super) use windows::open_application_window;
#[cfg(target_os = "macos")]
pub(super) use windows::{handle_windowless_command, reopen_application};
use workspace_storage::WorkspaceLock;
pub(super) use workspace_storage::workspace_snapshot_path;

const TERMINAL_COLUMNS: usize = 96;
const TERMINAL_ROWS: usize = 24;
const WORKSPACE_SNAPSHOT_VERSION: u32 = 1;
const WORKSPACE_SNAPSHOT_FILE: &str = "workspace.json";
const SETTINGS_FILE: &str = "settings.json";
const STATUS_TOAST_DURATION: Duration = Duration::from_secs(3);
const DEFAULT_NAVIGATOR_WIDTH: u16 = 240;
const MIN_NAVIGATOR_WIDTH: u16 = 160;
const MAX_NAVIGATOR_WIDTH: u16 = 480;
const MAX_WORKSPACE_SEARCH_MATCHES: usize = 100_000;
const MAX_CONCURRENT_SFTP_TRANSFERS: usize = 3;
static NEXT_WORKSPACE_DRAG_ID: AtomicU64 = AtomicU64::new(1);

const fn default_navigator_width() -> u16 {
    DEFAULT_NAVIGATOR_WIDTH
}

type PaneInputRouter = Rc<dyn Fn(&PaneInput, &mut Window, &mut App)>;
type PaneSelectionRouter = Rc<dyn Fn(&PaneSelection, &mut Window, &mut App)>;
type PaneScrollRouter = Rc<dyn Fn(&PaneScroll, &mut Window, &mut App)>;
type PaneResizeRouter = Rc<dyn Fn(&PaneResize, &mut Window, &mut App)>;
type PaneLinkRouter = Rc<dyn Fn(&PaneLink, &mut Window, &mut App)>;
type PaneLinkHoverRouter = Rc<dyn Fn(&PaneLinkHover, &mut Window, &mut App)>;
type DockCommandRouter = Rc<dyn Fn(&DockCommand, &mut Window, &mut App)>;
type SplitResizeRouter = Rc<dyn Fn(&SplitResize, &mut Window, &mut App)>;
type ContextMenuRouter = Rc<dyn Fn(&WorkspaceContextMenuEvent, &mut Window, &mut App)>;

thread_local! {
    static WORKSPACE_REGISTRY: RefCell<Vec<WeakEntity<TerminalWorkspace>>> = const {
        RefCell::new(Vec::new())
    };
}

struct SplitResize {
    split_id: SharedString,
    stack_id: SharedString,
    axis: DockAxis,
    ratio: u16,
}

struct PaneServices<'a> {
    shell_profiles: &'a [TerminalShellProfile],
    ssh_profiles: &'a [SshProfile],
    task_profiles: &'a [TaskProfile],
    shell_arguments: &'a [String],
    shell_environment: &'a std::collections::BTreeMap<String, String>,
    login_shell: bool,
    output_events: &'a async_channel::Sender<()>,
    scrollback_lines: usize,
    ambiguous_width_is_wide: bool,
}

#[derive(Default)]
struct SearchCacheState {
    pane_id: SharedString,
    query: String,
    indexed_rows: usize,
    history_origin: u64,
    reset_sequence: u64,
    options: WorkspaceSearchOptions,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct WorkspaceSearchOptions {
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    selection_only: bool,
    command_output_only: bool,
}

impl From<WorkspaceSearchOptions> for TerminalSearchOptions {
    fn from(options: WorkspaceSearchOptions) -> Self {
        Self {
            case_sensitive: options.case_sensitive,
            whole_word: options.whole_word,
            regex: options.regex,
            selection_only: options.selection_only,
            command_output_only: options.command_output_only,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct CommandAvailability {
    has_pane: bool,
    has_session: bool,
    has_selection: bool,
    has_link: bool,
    has_multiple_panes: bool,
    tab_index: usize,
    tab_count: usize,
    has_search_results: bool,
    has_closed_tab: bool,
    can_persist: bool,
    has_saved_workspace: bool,
}

#[derive(Clone)]
struct PaneEventRouters {
    input: PaneInputRouter,
    selection: PaneSelectionRouter,
    scroll: PaneScrollRouter,
    resize: PaneResizeRouter,
    link: PaneLinkRouter,
    link_hover: PaneLinkHoverRouter,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct TerminalWorkspaceSnapshot {
    version: u32,
    layout: DockLayout,
    panes: Vec<TerminalPaneSnapshot>,
    active_stack_id: String,
    active_pane_id: String,
    next_pane: usize,
    next_stack: usize,
    #[serde(default)]
    window: Option<WindowSnapshot>,
    #[serde(default)]
    navigator_visible: bool,
    #[serde(default = "default_navigator_width")]
    navigator_width: u16,
    #[serde(default)]
    navigator_collapsed: bool,
    #[serde(default)]
    pane_zoomed: bool,
    #[serde(default)]
    terminal_font_size: u16,
    #[serde(default)]
    search_options: WorkspaceSearchOptions,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct WindowSnapshot {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    state: WindowSnapshotState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum WindowSnapshotState {
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct TerminalPaneSnapshot {
    id: String,
    title: String,
    #[serde(default)]
    custom_title: bool,
    shell: String,
    working_directory: Option<PathBuf>,
    columns: usize,
    rows: usize,
    lifecycle: TerminalPaneLifecycleSnapshot,
    dirty: bool,
    busy: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum TerminalPaneLifecycleSnapshot {
    Running,
    Exited { code: i32 },
}

#[derive(Clone)]
struct PaneInput {
    pane_id: SharedString,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct PaneSelection {
    pane_id: SharedString,
    selection: TerminalSelection,
}

#[derive(Clone)]
struct PaneScroll {
    pane_id: SharedString,
    delta: isize,
}

#[derive(Clone)]
struct PaneResize {
    pane_id: SharedString,
    size: TerminalGridSize,
}

#[derive(Clone)]
struct PaneLink {
    pane_id: SharedString,
    uri: SharedString,
}

#[derive(Clone)]
struct PaneLinkHover {
    pane_id: SharedString,
    uri: Option<SharedString>,
}

#[derive(Clone)]
enum PendingConfirmation {
    Command(WorkspaceCommand),
    ClosePane(DockTabSelection),
    ClosePanes(Vec<DockTabSelection>),
    Paste {
        pane_id: SharedString,
        text: String,
    },
    OpenLink(String),
    OpenSftp(Arc<SshProfile>),
    DeleteProfile(String),
    ImportSettings {
        file: String,
        settings: Box<AppSettings>,
    },
    RunTask(String),
    LaunchPane {
        command: WorkspaceCommand,
        pane_id: String,
        shell: String,
    },
    LaunchTemplate(String),
    SwitchWorkspace(String),
    DeleteRemote(Vec<(RemotePath, bool)>),
    DeleteLocal(Vec<(PathBuf, bool)>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InfoDialog {
    About,
    Settings,
    Diagnostics,
    KeyboardShortcuts,
    SftpBrowser,
    LocalFiles,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RemoteProtocol {
    Ssh,
    Sftp,
    Tmux,
    Project,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkspaceNamePrompt {
    Create,
    Rename,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SftpPrompt {
    CreateDirectory,
    Rename(RemotePath),
    LocalRename(PathBuf),
    LocalCreateDirectory(PathBuf),
}

#[derive(Clone)]
enum WorkspaceContextTarget {
    Terminal(SharedString),
    Tab(DockTabSelection),
}

#[derive(Clone)]
struct WorkspaceContextMenuState {
    target: WorkspaceContextTarget,
    anchor: Point<Pixels>,
}

#[derive(Clone)]
enum WorkspaceContextMenuEvent {
    Open {
        target: WorkspaceContextTarget,
        anchor: Point<Pixels>,
    },
    Close,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolbarMenuKind {
    #[cfg(target_os = "windows")]
    Application(usize),
    #[cfg(windows)]
    ApplicationList,
    NewTerminal,
    Split,
    More,
}

#[derive(Clone)]
struct PaneRenderState {
    id: SharedString,
    title: SharedString,
    shell: SharedString,
    status: TerminalTabStatus,
    model: SharedTerminalModel,
    input_state: Entity<TerminalInputState>,
    focus: FocusHandle,
    ansi_palette: [[u8; 3]; 16],
    visual_attention: bool,
    elevated: bool,
    lifecycle: PaneLifecycle,
    hovered_link: Option<SharedString>,
    search_matches: Vec<TerminalSearchMatch>,
    active_search_match: Option<usize>,
    accessible_text: SharedString,
    link_activation_modifier: TerminalLinkModifier,
    profile_icon: Option<SharedString>,
    profile_color: Option<[u8; 3]>,
    font_family: SharedString,
    font_weight: u16,
    line_height_percent: u16,
    ligatures: bool,
    cursor_style: Option<TerminalCursorStyle>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PaneLifecycle {
    Starting,
    Running,
    Idle,
    Busy,
    Disconnected,
    Reconnecting,
    RequiresAttention(SharedString),
    Exited(i32),
    Closing,
    Failed(SharedString),
}

struct TerminalPane {
    id: SharedString,
    title: SharedString,
    custom_title: bool,
    shell: SharedString,
    working_directory: Option<PathBuf>,
    model: SharedTerminalModel,
    session: Option<LocalPtySession>,
    // Each SSH launch owns a distinct snapshot, even when reusing a saved profile.
    ssh_launch: Option<Arc<SshProfile>>,
    status: TerminalTabStatus,
    input_state: Entity<TerminalInputState>,
    focus: FocusHandle,
    last_bell_sequence: u64,
    last_notification_sequence: u64,
    visual_attention_deadline: Option<Instant>,
    lifecycle: PaneLifecycle,
    reader_closed_deadline: Option<Instant>,
    reconnect_attempts: u8,
    reconnect_deadline: Option<Instant>,
}

struct CrossWindowTab {
    pane: TerminalPane,
    pinned: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceDockDrag {
    source_workspace: u64,
    dock: DockDragPayload,
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = muxt, no_json)]
struct DropWorkspaceTab {
    payload: WorkspaceDockDrag,
    target: DockDropTarget,
}

impl Render for WorkspaceDockDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .child(format!("Move tab {}", self.dock.tab_id))
    }
}

#[derive(Default)]
struct WorkspaceRegistry(Vec<WeakEntity<TerminalWorkspace>>);
impl gpui::Global for WorkspaceRegistry {}

#[cfg(target_os = "macos")]
struct LastClosedWorkspace(PathBuf);
#[cfg(target_os = "macos")]
impl gpui::Global for LastClosedWorkspace {}

#[derive(Clone)]
struct DownloadDestination {
    path: PathBuf,
    directory: Arc<tempfile::TempDir>,
}

struct TerminalWorkspace {
    layout: DockLayout,
    panes: Vec<TerminalPane>,
    active_stack_id: SharedString,
    active_pane_id: SharedString,
    shell_profiles: Vec<TerminalShellProfile>,
    ssh_profiles: Vec<SshProfile>,
    settings: AppSettings,
    command_palette: Entity<CommandPalette>,
    palette_open: bool,
    profile_dialog: Option<remote_profiles::ProfileDialog>,
    search_input: Entity<TextInput>,
    search_open: bool,
    search_query: String,
    search_matches: Vec<TerminalSearchMatch>,
    search_index: usize,
    search_deadline: Option<Instant>,
    search_cancel: Arc<AtomicBool>,
    search_pending: bool,
    search_pane_id: SharedString,
    search_navigation: Option<isize>,
    search_cache: SearchCacheState,
    search_options: WorkspaceSearchOptions,
    search_error: Option<SharedString>,
    command_navigation_index: Option<usize>,
    rename_input: Entity<TextInput>,
    rename_open: bool,
    rename_value: String,
    remote_input: Entity<TextInput>,
    remote_value: String,
    remote_protocol: Option<RemoteProtocol>,
    settings_search_input: Entity<TextInput>,
    settings_query: String,
    settings_view: settings_ui::SettingsView,
    workspace_name_input: Entity<TextInput>,
    workspace_name_value: String,
    workspace_name_prompt: Option<WorkspaceNamePrompt>,
    sftp_input: Entity<TextInput>,
    sftp_value: String,
    sftp_prompt: Option<SftpPrompt>,
    autosave_deadline: Option<Instant>,
    next_pane: usize,
    next_stack: usize,
    info_dialog: Option<InfoDialog>,
    settings_error: Option<SharedString>,
    pending_confirmation: Option<PendingConfirmation>,
    context_menu: Option<WorkspaceContextMenuState>,
    context_menu_focus: FocusHandle,
    toolbar_menu: Option<ToolbarMenuKind>,
    #[cfg(target_os = "windows")]
    application_submenu: Option<usize>,
    toolbar_menu_active: Option<usize>,
    toolbar_menu_focus: FocusHandle,
    status: SharedString,
    timed_status: SharedString,
    status_deadline: Option<Instant>,
    output_events: async_channel::Sender<()>,
    navigator_visible: bool,
    navigator_width: u16,
    navigator_input: Entity<TextInput>,
    navigator_query: String,
    navigator_collapsed: bool,
    navigator_drag_pane: Option<SharedString>,
    pane_zoomed: bool,
    terminal_font_size: u16,
    window_snapshot: Option<WindowSnapshot>,
    closed_tabs: VecDeque<TerminalPaneSnapshot>,
    workspace_lock: Option<WorkspaceLock>,
    snapshot_path: PathBuf,
    focus_subscriptions: HashMap<SharedString, Vec<Subscription>>,
    focused_pane_id: Option<SharedString>,
    blink_visible: bool,
    last_blink: Instant,
    hovered_link: Option<PaneLink>,
    menu_availability: CommandAvailability,
    diagnostic_logger: Option<DiagnosticLogger>,
    settings_modified: Option<SystemTime>,
    settings_check_deadline: Instant,
    sftp_browser: Option<SftpBrowserState>,
    sftp_focus: FocusHandle,
    sftp_ui: sftp_ui::SftpUi,
    local_ui: local_ui::LocalUi,
    sftp_request_sequence: u64,
    sftp_request_cancel: Arc<AtomicBool>,
    sftp_cancellations: HashMap<u64, Arc<AtomicBool>>,
    sftp_download_destinations: HashMap<u64, DownloadDestination>,
    sftp_browser_generation: u64,
    workspace_drag_id: u64,
}
