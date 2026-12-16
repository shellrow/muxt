#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(test)]
mod command_palette;
mod commands;
use guic::prelude::{CommandPalette, CommandPaletteItem};
mod diagnostics;
mod local_files;
mod local_history;
mod local_ui;
mod remote_profiles;
mod settings;
mod settings_ui;
mod sftp;
mod sftp_explorer;
mod sftp_protocol;
mod sftp_ui;
mod storage;
mod toolbar;
use toolbar::Tool;
mod workspace_storage;
use gpui::prelude::FluentBuilder as _;
use workspace_storage::*;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    Menu as AppMenu, MenuItem as AppMenuItem, MouseButton, MouseMoveEvent, OsAction,
    ParentElement as _, PathPromptOptions, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, WindowBounds,
    WindowOptions, canvas, div, px, relative, rgb, size,
};
use guic::core::{AccessibilityElementExt as _, AccessibilityProps, Role};
use guic::prelude::{
    Button, ComponentSize, Dialog, DockAxis, DockCommand, DockDragPayload, DockDropTarget,
    DockDropZone, DockLayout, DockNode, DockPlacement, DockSplitResize, DockStackSelection,
    DockTab, DockTabSelection, DockTabs, Label, Menu as GuicMenu, MenuItem as GuicMenuItem, Root,
    TextInput,
};
use muxt_terminal::{
    LocalPtySession, SharedTerminalModel, Terminal, TerminalCursorStyle, TerminalExitStatus,
    TerminalGridSize, TerminalInputState, TerminalLinkModifier, TerminalModel, TerminalOptions,
    TerminalProcessStatus, TerminalReaderStatus, TerminalSearchMatch, TerminalSearchOptions,
    TerminalSelection, TerminalShellProfile, TerminalTabStatus, TerminalTransport as _,
    discover_shell_profiles, terminal_focus_event_bytes,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    env, fs,
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use commands::{
    ApplySetting, AvailabilityRequirement, DismissPalette, InvokeCommand, NavigatorQueryChanged,
    RemoteQueryChanged, RenameQueryChanged, SearchQueryChanged, SettingsQueryChanged,
    SftpQueryChanged, WorkspaceCommand, WorkspaceNameChanged,
};
use diagnostics::{DiagnosticLevel, DiagnosticLogger, install_crash_reporter};
use fs2::FileExt as _;
use guic::tokens::ThemeContextExt as _;
use settings::{
    AppSettings, BellBehavior, CursorPreference, LinkActivationModifier, NamedWorkspace,
    PortForwardDirection, ReconnectPolicy, SshProfile, TaskProfile, ThemePreference,
    platform_home_directory,
};
use sftp::{
    RemotePath, SftpBrowserState, SftpOperation, SftpSort, TransferDecision, TransferState,
    finish_download, run_sftp_batch_cancellable, run_sftp_operation_with_progress,
    unique_download_path,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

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

impl TerminalWorkspace {
    fn new(
        settings: AppSettings,
        settings_warning: Option<String>,
        snapshot_path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::initialize(settings, settings_warning, snapshot_path, None, cx)
    }

    fn initialize(
        settings: AppSettings,
        settings_warning: Option<String>,
        snapshot_path: PathBuf,
        project: Option<(&Path, &[String])>,
        cx: &mut Context<Self>,
    ) -> Self {
        let shell_profiles = discover_shell_profiles();
        let ssh_profiles = settings.merged_ssh_profiles();
        let (workspace_lock, lock_warning) = acquire_workspace_lock(&snapshot_path)
            .map(|file| (Some(file), None))
            .unwrap_or_else(|error| {
                (
                    None,
                    Some(format!("Workspace persistence is read-only: {error}")),
                )
            });
        let (output_events, output_receiver) = async_channel::bounded(1);
        let palette_items = command_palette_items(
            &settings,
            &ssh_profiles,
            CommandAvailability {
                has_pane: true,
                has_session: true,
                can_persist: workspace_lock.is_some(),
                has_saved_workspace: snapshot_path.is_file(),
                tab_count: 1,
                ..CommandAvailability::default()
            },
        );
        let command_palette = cx.new(|cx| {
            CommandPalette::new("muxt-command-palette", cx)
                .autofocus(true)
                .items(palette_items)
                .max_results(24)
                .on_activate(|item, window, cx| {
                    window.dispatch_action(
                        Box::new(InvokeCommand {
                            command: item.id().to_string(),
                        }),
                        cx,
                    );
                })
                .on_dismiss(|window, cx| {
                    window.dispatch_action(Box::new(DismissPalette), cx);
                })
        });
        let search_input = Self::create_search_input(String::new(), cx);
        let rename_input = Self::create_rename_input(String::new(), cx);
        let remote_input =
            Self::create_remote_input(String::new(), "user@host:port", "Remote destination", cx);
        let settings_search_input = Self::create_settings_search_input(String::new(), cx);
        let workspace_name_input = Self::create_workspace_name_input(String::new(), cx);
        let sftp_input = Self::create_sftp_input(String::new(), cx);
        let navigator_input = Self::create_navigator_input(String::new(), cx);
        let first_id = SharedString::from("terminal-1");
        let first_stack = SharedString::from("main");
        let navigator_visible = settings.navigator_visible;
        let navigator_width = settings.navigator_width;
        let terminal_font_size = settings.terminal_font_size;
        let default_profile = settings.default_profile.clone();
        let settings_modified = settings_path()
            .ok()
            .and_then(|path| path.metadata().ok())
            .and_then(|metadata| metadata.modified().ok());
        let (mut diagnostic_logger, logging_warning) =
            match platform_state_directory().and_then(|directory| {
                DiagnosticLogger::new(
                    &directory.join("logs"),
                    settings.diagnostic_log_max_bytes,
                    settings.diagnostic_log_files,
                    settings.debug_logging || settings.performance_tracing_enabled,
                )
            }) {
                Ok(logger) => (Some(logger), None),
                Err(error) => (
                    None,
                    Some(format!("Diagnostic logging is unavailable: {error}")),
                ),
            };
        if let Some(logger) = diagnostic_logger.as_mut() {
            let _ = logger.log(DiagnosticLevel::Info, "application", "Workspace starting");
        }
        let first_title = terminal_title(&default_profile, None, &shell_profiles);
        let mut workspace = Self {
            layout: DockLayout::new(DockNode::Tabs(DockTabs::new(
                first_stack.clone(),
                vec![DockTab::new(
                    first_id.clone(),
                    first_title.clone(),
                    default_profile.clone(),
                )],
            ))),
            panes: Vec::new(),
            active_stack_id: first_stack,
            active_pane_id: first_id,
            shell_profiles,
            ssh_profiles,
            settings,
            command_palette,
            palette_open: false,
            profile_dialog: None,
            search_input,
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_index: 0,
            search_deadline: None,
            search_cancel: Arc::new(AtomicBool::new(false)),
            search_pending: false,
            search_pane_id: SharedString::default(),
            search_navigation: None,
            search_cache: SearchCacheState::default(),
            search_options: WorkspaceSearchOptions::default(),
            search_error: None,
            command_navigation_index: None,
            rename_input,
            rename_open: false,
            rename_value: String::new(),
            remote_input,
            remote_value: String::new(),
            remote_protocol: None,
            settings_search_input,
            settings_query: String::new(),
            settings_view: Default::default(),
            workspace_name_input,
            workspace_name_value: String::new(),
            workspace_name_prompt: None,
            sftp_input,
            sftp_value: String::new(),
            sftp_prompt: None,
            autosave_deadline: None,
            next_pane: 2,
            next_stack: 2,
            info_dialog: None,
            settings_error: settings_warning.clone().map(SharedString::from),
            pending_confirmation: None,
            context_menu: None,
            context_menu_focus: cx.focus_handle(),
            toolbar_menu: None,
            #[cfg(target_os = "windows")]
            application_submenu: None,
            toolbar_menu_active: None,
            toolbar_menu_focus: cx.focus_handle(),
            status: SharedString::from(
                settings_warning
                    .clone()
                    .or(lock_warning)
                    .or(logging_warning)
                    .unwrap_or_else(|| "Workspace ready".to_string()),
            ),
            timed_status: SharedString::default(),
            status_deadline: None,
            output_events,
            navigator_visible,
            navigator_width,
            navigator_input,
            navigator_query: String::new(),
            navigator_collapsed: false,
            navigator_drag_pane: None,
            pane_zoomed: false,
            terminal_font_size,
            window_snapshot: None,
            closed_tabs: VecDeque::with_capacity(20),
            workspace_lock,
            snapshot_path,
            focus_subscriptions: HashMap::new(),
            focused_pane_id: None,
            blink_visible: true,
            last_blink: Instant::now(),
            hovered_link: None,
            menu_availability: CommandAvailability::default(),
            diagnostic_logger,
            settings_modified,
            settings_check_deadline: Instant::now() + Duration::from_secs(1),
            sftp_browser: None,
            sftp_focus: cx.focus_handle(),
            sftp_ui: sftp_ui::SftpUi::new(cx),
            local_ui: local_ui::LocalUi::new(cx),
            sftp_request_sequence: 0,
            sftp_request_cancel: Arc::new(AtomicBool::new(false)),
            sftp_cancellations: HashMap::new(),
            sftp_download_destinations: HashMap::new(),
            sftp_browser_generation: 0,
            workspace_drag_id: NEXT_WORKSPACE_DRAG_ID.fetch_add(1, Ordering::Relaxed),
        };
        let current = cx.entity();
        WORKSPACE_REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            registry.retain(|workspace| workspace.upgrade().is_some());
            if !registry.iter().any(|workspace| {
                workspace
                    .upgrade()
                    .is_some_and(|workspace| workspace.entity_id() == current.entity_id())
            }) {
                registry.push(current.downgrade());
            }
        });
        let restored_snapshot = workspace.snapshot_path.exists()
            || workspace
                .snapshot_path
                .with_extension("json.backup")
                .exists();
        if let Some((directory, profiles)) = project {
            workspace.configure_project(directory, profiles, cx);
        } else if restored_snapshot {
            match read_workspace_snapshot_from(&workspace.snapshot_path)
                .and_then(|snapshot| workspace.restore_snapshot(snapshot, cx))
            {
                Ok(()) => {
                    workspace.status = SharedString::from("Restored the previous workspace");
                }
                Err(error) => {
                    // Preserve recoverable user data; closing saves this fallback independently.
                    workspace.workspace_lock = None;
                    workspace.status = SharedString::from(format!(
                        "Started a read-only recovery workspace because restore failed: {error}"
                    ));
                    workspace.log_diagnostic(
                        DiagnosticLevel::Warning,
                        "workspace",
                        &format!("Workspace restore failed: {error}"),
                    );
                }
            }
        }
        // Do not run a placeholder shell (or its startup scripts) before
        // restoring a saved layout or starting a project.
        if workspace.panes.is_empty() {
            let settings = &workspace.settings;
            workspace.panes.push(Self::create_pane(
                workspace.active_pane_id.clone(),
                first_title,
                default_profile,
                configured_startup_directory(settings),
                PaneServices {
                    shell_profiles: &workspace.shell_profiles,
                    ssh_profiles: &workspace.ssh_profiles,
                    task_profiles: &settings.task_profiles,
                    shell_arguments: &settings.shell_arguments,
                    shell_environment: &settings.shell_environment,
                    login_shell: settings.login_shell,
                    output_events: &workspace.output_events,
                    scrollback_lines: settings.scrollback_lines,
                    ambiguous_width_is_wide: settings.ambiguous_width == 2,
                },
                cx,
            ));
        }
        if project.is_none() && !restored_snapshot {
            let startup_profiles = workspace
                .ssh_profiles
                .iter()
                .filter(|profile| profile.connect_on_startup)
                .map(|profile| profile.id.clone())
                .collect::<Vec<_>>();
            for profile_id in startup_profiles {
                workspace.open_remote(&profile_id, false, cx);
            }
        }
        if let Some(warning) = settings_warning.as_deref() {
            workspace.log_diagnostic(DiagnosticLevel::Warning, "settings", warning);
        }
        cx.on_app_quit(|this, _| {
            if this.workspace_lock.is_some() {
                let _ = write_workspace_snapshot_to(&this.snapshot_path, &this.snapshot());
            }
            async {}
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while output_receiver.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.refresh_output(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this.update(cx, |this, cx| this.refresh_output(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        workspace
    }

    fn create_search_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("terminal-history-search", cx)
                .placeholder("Search terminal history")
                .accessible_label("Terminal history search")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SearchQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_rename_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("terminal-tab-rename", cx)
                .placeholder("Tab name")
                .accessible_label("New terminal tab name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(RenameQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_remote_input(
        value: String,
        placeholder: &'static str,
        accessible_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("remote-quick-connect", cx)
                .placeholder(placeholder)
                .accessible_label(accessible_label)
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(RemoteQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_settings_search_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("settings-search", cx)
                .placeholder("Search settings")
                .accessible_label("Search settings")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SettingsQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_workspace_name_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("workspace-name", cx)
                .placeholder("Workspace name")
                .accessible_label("Workspace name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(WorkspaceNameChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_sftp_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("sftp-name", cx)
                .placeholder("Name")
                .accessible_label("File or folder name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SftpQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_navigator_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("session-navigator-filter", cx)
                .placeholder("Filter sessions")
                .accessible_label("Filter workspaces and sessions")
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(NavigatorQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_pane(
        id: SharedString,
        title: impl Into<SharedString>,
        shell: impl Into<SharedString>,
        working_directory: Option<PathBuf>,
        services: PaneServices<'_>,
        cx: &mut Context<Self>,
    ) -> TerminalPane {
        let title = title.into();
        let shell = shell.into();
        let model = Rc::new(RefCell::new(
            TerminalModel::new(TERMINAL_COLUMNS, TERMINAL_ROWS)
                .max_scrollback(services.scrollback_lines)
                .max_scrollback_bytes(16 * 1024 * 1024)
                .ambiguous_width(services.ambiguous_width_is_wide),
        ));
        let session = spawn_shell(
            shell.as_ref(),
            TERMINAL_COLUMNS,
            TERMINAL_ROWS,
            working_directory.as_ref(),
            services,
        );
        let (session, status, lifecycle) = match session {
            Ok(session) => (
                Some(session),
                TerminalTabStatus::running(),
                PaneLifecycle::Idle,
            ),
            Err(error) => {
                model
                    .borrow_mut()
                    .write(&format!("failed to start shell `{shell}`: {error}\r\n"));
                (
                    None,
                    TerminalTabStatus::exited(-1),
                    PaneLifecycle::Failed(SharedString::from(error.to_string())),
                )
            }
        };
        TerminalPane {
            id,
            title,
            custom_title: false,
            shell,
            working_directory,
            model,
            session,
            status,
            input_state: cx.new(|_| TerminalInputState::new()),
            focus: cx.focus_handle(),
            last_bell_sequence: 0,
            last_notification_sequence: 0,
            visual_attention_deadline: None,
            lifecycle,
            reader_closed_deadline: None,
            reconnect_attempts: 0,
            reconnect_deadline: None,
        }
    }

    fn render_states(&self) -> Vec<PaneRenderState> {
        self.panes
            .iter()
            .map(|pane| {
                let profile_style = pane
                    .shell
                    .strip_prefix("ssh:")
                    .or_else(|| pane.shell.strip_prefix("sftp:"))
                    .and_then(|id| self.ssh_profiles.iter().find(|profile| profile.id == id));
                let (search_matches, active_search_match) = if self.search_open
                    && pane.id == self.active_pane_id
                    && !self.search_matches.is_empty()
                {
                    visible_search_matches(
                        &pane.model.borrow(),
                        &self.search_matches,
                        self.search_index,
                    )
                } else {
                    (Vec::new(), None)
                };
                PaneRenderState {
                    id: pane.id.clone(),
                    title: pane.title.clone(),
                    shell: pane.shell.clone(),
                    status: pane.status,
                    model: pane.model.clone(),
                    input_state: pane.input_state.clone(),
                    focus: pane.focus.clone(),
                    ansi_palette: self.settings.ansi_palette,
                    visual_attention: pane
                        .visual_attention_deadline
                        .is_some_and(|deadline| Instant::now() < deadline),
                    elevated: pane_is_elevated(pane, &self.ssh_profiles),
                    lifecycle: pane.lifecycle.clone(),
                    hovered_link: self
                        .hovered_link
                        .as_ref()
                        .filter(|link| link.pane_id == pane.id)
                        .map(|link| link.uri.clone()),
                    search_matches,
                    active_search_match,
                    accessible_text: SharedString::from(accessible_terminal_text(
                        &pane.model.borrow(),
                    )),
                    link_activation_modifier: match self.settings.link_activation_modifier {
                        LinkActivationModifier::Secondary => TerminalLinkModifier::Secondary,
                        LinkActivationModifier::Alt => TerminalLinkModifier::Alt,
                        LinkActivationModifier::Control => TerminalLinkModifier::Control,
                    },
                    profile_icon: profile_style
                        .and_then(|profile| profile.icon.clone())
                        .map(SharedString::from),
                    profile_color: profile_style.and_then(|profile| profile.color),
                    font_family: SharedString::from(self.settings.terminal_font_family.clone()),
                    font_weight: self.settings.terminal_font_weight,
                    line_height_percent: self.settings.terminal_line_height_percent,
                    ligatures: self.settings.terminal_ligatures,
                    cursor_style: match self.settings.cursor {
                        CursorPreference::Application => None,
                        CursorPreference::Block => Some(TerminalCursorStyle::Block),
                        CursorPreference::Underline => Some(TerminalCursorStyle::Underline),
                        CursorPreference::Bar => Some(TerminalCursorStyle::Bar),
                    },
                }
            })
            .collect()
    }

    fn command_availability(&self) -> CommandAvailability {
        let active_tabs = find_stack(self.layout.root(), &self.active_stack_id);
        let tab_count = active_tabs.map_or(0, |tabs| tabs.tabs().len());
        let tab_index = active_tabs
            .and_then(|tabs| {
                tabs.tabs()
                    .iter()
                    .position(|tab| tab.id() == &self.active_pane_id)
            })
            .unwrap_or(0);
        let selected_text = self.selected_text();
        CommandAvailability {
            has_pane: self.active_pane().is_some(),
            has_session: self
                .active_pane()
                .is_some_and(|pane| pane.session.is_some()),
            has_selection: selected_text.as_ref().is_some_and(|text| !text.is_empty()),
            has_link: self
                .hovered_link
                .as_ref()
                .is_some_and(|link| link.pane_id == self.active_pane_id)
                || selected_text
                    .as_deref()
                    .and_then(validated_http_url)
                    .is_some(),
            has_multiple_panes: matches!(self.layout.root(), DockNode::Split { .. }),
            tab_index,
            tab_count,
            has_search_results: self.search_open
                && (self.search_pending
                    || self.search_deadline.is_some()
                    || !self.search_matches.is_empty()),
            has_closed_tab: !self.closed_tabs.is_empty(),
            can_persist: self.workspace_lock.is_some(),
            has_saved_workspace: self.snapshot_path.is_file(),
        }
    }

    fn refresh_application_menus(&self, cx: &mut Context<Self>) {
        cx.set_menus(application_menus(
            self.command_availability(),
            &self.settings,
            &self.shell_profiles,
            &self.ssh_profiles,
        ));
    }

    fn snapshot(&self) -> TerminalWorkspaceSnapshot {
        TerminalWorkspaceSnapshot {
            version: WORKSPACE_SNAPSHOT_VERSION,
            layout: self.layout.clone(),
            panes: self
                .panes
                .iter()
                .map(|pane| TerminalPaneSnapshot {
                    id: pane.id.to_string(),
                    title: pane.title.to_string(),
                    custom_title: pane.custom_title,
                    shell: pane.shell.to_string(),
                    working_directory: pane.working_directory.clone(),
                    columns: pane.model.borrow().columns(),
                    rows: pane.model.borrow().rows(),
                    lifecycle: pane_lifecycle_snapshot(pane.status),
                    dirty: pane.status.dirty,
                    busy: pane.status.busy,
                })
                .collect(),
            active_stack_id: self.active_stack_id.to_string(),
            active_pane_id: self.active_pane_id.to_string(),
            next_pane: self.next_pane,
            next_stack: self.next_stack,
            window: self.window_snapshot,
            navigator_visible: self.navigator_visible,
            navigator_width: self.navigator_width,
            navigator_collapsed: self.navigator_collapsed,
            pane_zoomed: self.pane_zoomed,
            terminal_font_size: self.terminal_font_size,
            search_options: self.search_options,
        }
    }

    fn restore_snapshot(
        &mut self,
        snapshot: TerminalWorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        validate_workspace_snapshot(&snapshot)?;

        self.terminate_all_sessions();

        let panes = snapshot
            .panes
            .iter()
            .map(|pane| {
                let working_directory =
                    if pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:") {
                        pane.working_directory.clone()
                    } else {
                        pane.working_directory
                            .clone()
                            .or_else(current_working_directory)
                    };
                let known_shell = pane.shell == "default"
                    || pane.shell == self.settings.default_profile
                    || self.shell_profiles.iter().any(|profile| profile.id().as_ref() == pane.shell);
                let restore_stopped = !known_shell
                    || pane.shell.starts_with("task:")
                    || pane.shell.starts_with("ssh:")
                    || pane.shell.starts_with("sftp:")
                    || pane.shell.starts_with("tmux:")
                    || pane.shell.starts_with("tmux-new:");
                let mut restored = if restore_stopped {
                    let model = Rc::new(RefCell::new(
                        TerminalModel::new(pane.columns.max(1), pane.rows.max(1))
                            .max_scrollback(self.settings.scrollback_lines).max_scrollback_bytes(16 * 1024 * 1024)
                            .ambiguous_width(self.settings.ambiguous_width == 2),
                    ));
                    model.borrow_mut().write(if pane.shell.starts_with("task:") {
                        "Task restored without running. Use Restart Terminal to run it explicitly.\r\n"
                    } else if pane.shell.starts_with("tmux:")
                        || pane.shell.starts_with("tmux-new:")
                    {
                        "tmux attachment restored disconnected. Use Restart Terminal to attach explicitly.\r\n"
                    } else if pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:") {
                        "Remote session restored disconnected. Use Restart Terminal to reconnect.\r\n"
                    } else {
                        "Custom command restored without running. Use Restart Terminal to run it explicitly.\r\n"
                    });
                    TerminalPane {
                        id: SharedString::from(pane.id.clone()),
                        title: SharedString::from(pane.title.clone()),
                        custom_title: pane.custom_title,
                        shell: SharedString::from(pane.shell.clone()),
                        working_directory,
                        model,
                        session: None,
                        status: TerminalTabStatus::exited(0),
                        input_state: cx.new(|_| TerminalInputState::new()),
                        focus: cx.focus_handle(),
                        last_bell_sequence: 0,
                        last_notification_sequence: 0,
                        visual_attention_deadline: None,
                        lifecycle: PaneLifecycle::Disconnected,
                        reader_closed_deadline: None,
                        reconnect_attempts: 0,
                        reconnect_deadline: None,
                    }
                } else {
                    Self::create_pane(
                        SharedString::from(pane.id.clone()),
                        pane.title.clone(),
                        pane.shell.clone(),
                        working_directory,
                        PaneServices {
                            shell_profiles: &self.shell_profiles,
                            ssh_profiles: &self.ssh_profiles,
                            task_profiles: &self.settings.task_profiles,
                            shell_arguments: &self.settings.shell_arguments,
                            shell_environment: &self.settings.shell_environment,
                            login_shell: self.settings.login_shell,
                            output_events: &self.output_events,
                            scrollback_lines: self.settings.scrollback_lines,
                            ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
                        },
                        cx,
                    )
                };
                restored
                    .model
                    .borrow_mut()
                    .resize(pane.columns.max(1), pane.rows.max(1));
                if let Some(session) = &mut restored.session {
                    let _ = session.resize(pane.columns.max(1), pane.rows.max(1));
                }
                // The new process owns its activity indicators and terminal output.
                restored.custom_title = pane.custom_title;
                if !restored.custom_title {
                    restored.title = reported_terminal_title(&restored.title, &self.shell_profiles);
                }
                restored
            })
            .collect::<Vec<_>>();

        self.layout = normalize_legacy_split_ratios(snapshot.layout);
        self.panes = panes;
        self.active_stack_id = valid_stack_id(&self.layout, &snapshot.active_stack_id)
            .unwrap_or_else(|| {
                self.layout
                    .stack_ids()
                    .first()
                    .cloned()
                    .unwrap_or_else(|| SharedString::from("main"))
            });
        self.active_pane_id = self
            .panes
            .iter()
            .find(|pane| pane.id.as_ref() == snapshot.active_pane_id)
            .or_else(|| self.panes.first())
            .map(|pane| pane.id.clone())
            .unwrap_or_else(|| SharedString::from("terminal-1"));
        let _ = self
            .layout
            .select_tab(&self.active_stack_id, &self.active_pane_id);
        self.next_pane = snapshot
            .next_pane
            .max(next_number_after_prefix(&self.panes, "terminal-"));
        self.next_stack = snapshot.next_stack.max(next_stack_number(&self.layout));
        self.window_snapshot = snapshot.window;
        self.navigator_visible = snapshot.navigator_visible;
        self.navigator_width = snapshot
            .navigator_width
            .clamp(MIN_NAVIGATOR_WIDTH, MAX_NAVIGATOR_WIDTH);
        self.navigator_collapsed = snapshot.navigator_collapsed;
        self.pane_zoomed = snapshot.pane_zoomed;
        self.terminal_font_size = if snapshot.terminal_font_size == 0 {
            self.settings.terminal_font_size
        } else {
            snapshot.terminal_font_size.clamp(8, 48)
        };
        self.search_options = snapshot.search_options;
        self.closed_tabs.clear();
        self.reset_pane_bindings(cx);
        self.info_dialog = None;
        self.pending_confirmation = None;
        self.context_menu = None;
        self.status = SharedString::from("Restored workspace snapshot");
        cx.notify();
        Ok(())
    }

    fn save_workspace(&mut self, cx: &mut Context<Self>) {
        self.persist_workspace(cx);
    }

    fn persist_workspace(&mut self, cx: &mut Context<Self>) -> bool {
        if self.workspace_lock.is_none() {
            self.status =
                SharedString::from("Workspace save failed: another Muxt process owns the snapshot");
            cx.notify();
            return false;
        }
        let saved = match write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot()) {
            Ok(()) => {
                self.autosave_deadline = None;
                self.status = SharedString::from(format!(
                    "Saved workspace to {}",
                    self.snapshot_path.display()
                ));
                true
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace save failed: {error}"));
                false
            }
        };
        cx.notify();
        saved
    }

    fn persist_all_before_quit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.persist_before_close(cx) {
            return false;
        }
        let current = cx.entity().entity_id();
        let windows = cx.default_global::<WorkspaceRegistry>().0.clone();
        let mut saved = true;
        for window in windows {
            if window.entity_id() == current {
                continue;
            }
            if let Some(window) = window.upgrade() {
                saved &= window.update(cx, |workspace, cx| workspace.persist_before_close(cx));
            }
        }
        if !saved {
            self.status = SharedString::from(
                "Quit cancelled: another window has a file operation or storage error; resolve it and retry",
            );
            cx.notify();
        }
        saved
    }

    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.persist_before_close(cx) {
            #[cfg(target_os = "macos")]
            cx.set_global(LastClosedWorkspace(self.snapshot_path.clone()));
            window.remove_window();
        }
    }

    fn persist_before_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.local_ui.busy() {
            self.status = "Finish or cancel the file operation before closing this window".into();
            self.info_dialog = Some(InfoDialog::LocalFiles);
            cx.notify();
            return false;
        }
        // A read-only window must remain closable without overwriting its owner.
        if self.workspace_lock.is_none() {
            let independent = independent_window_snapshot_path().and_then(|path| {
                let lock = acquire_workspace_lock(&path)?;
                Ok((path, lock))
            });
            match independent {
                Ok((path, lock)) => {
                    self.snapshot_path = path;
                    self.workspace_lock = Some(lock);
                }
                Err(error) => {
                    self.status =
                        SharedString::from(format!("Workspace recovery save failed: {error}"));
                    cx.notify();
                    return false;
                }
            }
        }
        self.persist_workspace(cx)
    }

    fn restore_saved_workspace(&mut self, cx: &mut Context<Self>) {
        match read_workspace_snapshot_from(&self.snapshot_path)
            .and_then(|snapshot| self.restore_snapshot(snapshot, cx))
        {
            Ok(()) => {}
            Err(error) => {
                self.status = SharedString::from(format!("Workspace restore failed: {error}"));
                cx.notify();
            }
        }
    }

    fn reset_workspace(&mut self, cx: &mut Context<Self>) {
        self.terminate_all_sessions();
        let first_id = SharedString::from("terminal-1");
        let first_stack = SharedString::from("main");
        let pane = Self::create_pane(
            first_id.clone(),
            terminal_title(&self.settings.default_profile, None, &self.shell_profiles),
            self.settings.default_profile.clone(),
            configured_startup_directory(&self.settings),
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        self.layout = DockLayout::new(DockNode::Tabs(DockTabs::new(
            first_stack.clone(),
            vec![DockTab::new(
                first_id.clone(),
                pane.title.clone(),
                pane.shell.clone(),
            )],
        )));
        self.panes = vec![pane];
        self.active_stack_id = first_stack;
        self.active_pane_id = first_id;
        self.next_pane = 2;
        self.next_stack = 2;
        self.closed_tabs.clear();
        self.reset_pane_bindings(cx);
        self.pending_confirmation = None;
        self.context_menu = None;
        self.mark_structure_changed();
        self.status = SharedString::from("Reset workspace");
        cx.notify();
    }

    // A restored pane can reuse an old ID with a new focus handle and model.
    fn reset_pane_bindings(&mut self, cx: &mut Context<Self>) {
        self.focus_subscriptions.clear();
        self.focused_pane_id = None;
        self.hovered_link = None;
        self.command_navigation_index = None;
        self.update_search_query(&self.search_query.clone(), cx);
    }

    fn terminate_all_sessions(&mut self) {
        for pane in &mut self.panes {
            if let Some(session) = &mut pane.session {
                let _ = session.terminate();
            }
        }
    }

    fn focus_active_terminal_if_unobstructed(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open
            && !self.search_open
            && self.profile_dialog.is_none()
            && !self.rename_open
            && self.info_dialog.is_none()
            && self.pending_confirmation.is_none()
            && self.context_menu.is_none()
            && self.toolbar_menu.is_none()
            && self.remote_protocol.is_none()
            && self.workspace_name_prompt.is_none()
            && self.sftp_prompt.is_none()
            && let Some(pane) = self.active_pane()
        {
            window.focus(&pane.focus, cx);
        }
    }

    fn focus_active_terminal_next_frame(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Keep key bindings reachable between dismissal and the next layout pass.
        self.focus_active_terminal_if_unobstructed(window, cx);
        cx.on_next_frame(window, |this, window, cx| {
            this.focus_active_terminal_if_unobstructed(window, cx);
        });
    }

    fn add_terminal(&mut self, shell: &str, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.clone())
            .or_else(|| configured_startup_directory(&self.settings));
        self.add_terminal_in_directory(shell, directory, window, cx);
    }

    fn add_terminal_in_directory(
        &mut self,
        shell: &str,
        directory: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.len() >= 16 {
            self.status =
                "Workspace limit: close a pane before opening another (16 maximum)".into();
            cx.notify();
            return;
        }
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let title = terminal_title(shell, Some(self.next_pane - 1), &self.shell_profiles);
        let pane = Self::create_pane(
            id.clone(),
            title.clone(),
            shell,
            directory,
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        self.layout.insert_tab(
            self.active_stack_id.as_ref(),
            DockTab::new(id.clone(), title, shell),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.status = SharedString::from(format!("Added {shell} terminal"));
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn split_active(
        &mut self,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }
        let shell = self
            .active_pane()
            .map(|pane| pane.shell.to_string())
            .unwrap_or_else(|| "default".to_string());
        let pane_id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let stack_id = SharedString::from(format!("split-{}", self.next_stack));
        self.next_stack += 1;
        let title = terminal_title(&shell, Some(self.next_pane - 1), &self.shell_profiles);
        let pane = Self::create_pane(
            pane_id.clone(),
            title.clone(),
            shell.clone(),
            self.active_pane()
                .and_then(|pane| pane.working_directory.clone())
                .or_else(current_working_directory),
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        if self.layout.split_stack_with_tab(
            self.active_stack_id.as_ref(),
            placement,
            stack_id.clone(),
            DockTab::new(pane_id.clone(), title, shell),
        ) {
            self.pane_zoomed = false;
            let _ = self.layout.resize_split(&stack_id, 500);
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id;
            self.panes.push(pane);
            self.status = SharedString::from("Split terminal pane");
            self.mark_structure_changed();
            self.focus_active_terminal_next_frame(window, cx);
        }
        cx.notify();
    }

    fn terminate_active(&mut self, cx: &mut Context<Self>) {
        self.close_active_session(false, cx);
    }

    fn force_close_active(&mut self, cx: &mut Context<Self>) {
        self.close_active_session(true, cx);
    }

    fn close_active_session(&mut self, force: bool, cx: &mut Context<Self>) {
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            if let Some(session) = &mut pane.session {
                let result = if force {
                    session.force_close()
                } else {
                    session.request_graceful_close()
                };
                match result {
                    Ok(()) => {
                        let verb = if force {
                            "Force closed"
                        } else {
                            "Close requested for"
                        };
                        pane.status.busy = true;
                        pane.lifecycle = PaneLifecycle::Closing;
                        self.status = SharedString::from(format!("{verb} {}", pane.title));
                    }
                    Err(error) => {
                        let verb = if force {
                            "Force close"
                        } else {
                            "Graceful close"
                        };
                        self.status = SharedString::from(format!(
                            "{verb} failed for {}: {error}",
                            pane.title
                        ));
                        pane.lifecycle =
                            PaneLifecycle::Failed(SharedString::from(error.to_string()));
                    }
                }
            } else {
                self.status = SharedString::from(format!("{} has no running session", pane.title));
            }
            cx.notify();
        }
    }

    fn restart_active(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        else {
            return;
        };
        pane.model
            .borrow_mut()
            .write("\r\nrestarting session...\r\n");
        pane.reader_closed_deadline = None;
        pane.reconnect_deadline = None;
        pane.reconnect_attempts = 0;
        pane.lifecycle = if pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:") {
            PaneLifecycle::Reconnecting
        } else {
            PaneLifecycle::Starting
        };
        // Replies belong to the old child even when the pane retains its history.
        drop(pane.model.borrow_mut().take_response_bytes());
        let restart_result = if let Some(session) = &mut pane.session {
            session.restart()
        } else {
            spawn_shell(
                pane.shell.as_ref(),
                pane.model.borrow().columns(),
                pane.model.borrow().rows(),
                pane.working_directory.as_ref(),
                PaneServices {
                    shell_profiles: &self.shell_profiles,
                    ssh_profiles: &self.ssh_profiles,
                    task_profiles: &self.settings.task_profiles,
                    shell_arguments: &self.settings.shell_arguments,
                    shell_environment: &self.settings.shell_environment,
                    login_shell: self.settings.login_shell,
                    output_events: &self.output_events,
                    scrollback_lines: self.settings.scrollback_lines,
                    ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
                },
            )
            .map(|session| {
                pane.session = Some(session);
            })
        };
        match restart_result {
            Ok(()) => {
                pane.status = TerminalTabStatus::running();
                pane.lifecycle = PaneLifecycle::Running;
                self.status = SharedString::from(format!("Restarted {}", pane.title));
            }
            Err(error) => {
                pane.session = None;
                pane.status = TerminalTabStatus::exited(-1);
                pane.lifecycle = PaneLifecycle::Failed(SharedString::from(error.to_string()));
                pane.model.borrow_mut().write(&format!(
                    "failed to restart shell `{}`: {error}\r\n",
                    pane.shell
                ));
                self.status = SharedString::from(format!("Restart failed: {error}"));
            }
        }
        cx.notify();
    }

    fn close_pane(
        &mut self,
        selection: &DockTabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.len() <= 1 {
            self.status = SharedString::from("The last terminal cannot be closed");
            cx.notify();
            return;
        }
        if find_stack(self.layout.root(), selection.stack_id()).is_some_and(|tabs| {
            tabs.tabs()
                .iter()
                .find(|tab| tab.id() == selection.tab_id())
                .is_some_and(DockTab::is_pinned)
        }) {
            self.status = SharedString::from("Pinned terminal tab cannot be closed");
            cx.notify();
            return;
        }
        let should_confirm = self
            .panes
            .iter()
            .find(|pane| pane.id == *selection.tab_id())
            .is_some_and(|pane| self.pane_requires_close_confirmation(pane));
        if should_confirm {
            let _ = self
                .layout
                .select_tab(selection.stack_id(), selection.tab_id());
            self.active_stack_id = selection.stack_id().clone();
            self.active_pane_id = selection.tab_id().clone();
            self.pending_confirmation = Some(PendingConfirmation::ClosePane(selection.clone()));
            cx.notify();
            return;
        }
        self.close_pane_now(selection, window, cx);
    }

    fn close_pane_now(
        &mut self,
        selection: &DockTabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .layout
            .close_tab(selection.stack_id().as_ref(), selection.tab_id().as_ref())
        {
            return;
        }
        let pane_id = selection.tab_id().clone();
        if let Some(index) = self.panes.iter().position(|pane| pane.id == pane_id) {
            let closed = pane_snapshot(&self.panes[index]);
            if let Some(session) = &mut self.panes[index].session {
                let _ = session.terminate();
            }
            self.panes.remove(index);
            self.closed_tabs.push_front(closed);
            self.closed_tabs.truncate(20);
        }
        self.sync_active_dock_selection();
        self.status = SharedString::from("Closed terminal pane");
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn duplicate_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some((title, shell, working_directory)) = self.active_pane().map(|pane| {
            (
                pane.title.clone(),
                pane.shell.clone(),
                pane.working_directory.clone(),
            )
        }) else {
            return;
        };
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let mut pane = Self::create_pane(
            id.clone(),
            format!("{} Copy", title),
            shell.clone(),
            working_directory,
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        pane.custom_title = true;
        self.layout.insert_tab(
            &self.active_stack_id,
            DockTab::new(id.clone(), pane.title.clone(), shell),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.status = SharedString::from("Duplicated terminal tab");
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn request_close_panes(
        &mut self,
        selections: Vec<DockTabSelection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selections = selections
            .into_iter()
            .filter(|selection| self.panes.iter().any(|pane| pane.id == *selection.tab_id()))
            .collect::<Vec<_>>();
        if selections.is_empty() {
            self.status = SharedString::from("No tabs available to close");
            cx.notify();
            return;
        }
        let should_confirm = selections.iter().any(|selection| {
            self.panes
                .iter()
                .find(|pane| pane.id == *selection.tab_id())
                .is_some_and(|pane| self.pane_requires_close_confirmation(pane))
        });
        if should_confirm {
            self.pending_confirmation = Some(PendingConfirmation::ClosePanes(selections));
            cx.notify();
        } else {
            self.close_panes_now(&selections, window, cx);
        }
    }

    fn close_panes_now(
        &mut self,
        selections: &[DockTabSelection],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut closed = 0;
        for selection in selections {
            if self.panes.len() <= 1 {
                break;
            }
            let before = self.panes.len();
            self.close_pane_now(selection, window, cx);
            closed += usize::from(self.panes.len() < before);
        }
        if closed > 0 {
            self.status = SharedString::from(format!("Closed {closed} terminal tabs"));
            cx.notify();
        }
    }

    fn pane_requires_close_confirmation(&self, pane: &TerminalPane) -> bool {
        let confirm_running = self
            .settings
            .profile_close_confirmation
            .get(pane.shell.as_ref())
            .copied()
            .unwrap_or(self.settings.confirm_close_running);
        close_requires_confirmation(
            confirm_running,
            self.settings.confirm_close_idle_shells,
            pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:"),
            pane.session.is_some(),
            &pane.lifecycle,
        )
    }

    fn close_other_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selections = find_stack(self.layout.root(), &self.active_stack_id)
            .map(|tabs| other_unpinned_tab_selections(tabs, &self.active_pane_id))
            .unwrap_or_default();
        self.request_close_panes(selections, window, cx);
    }

    fn close_tabs_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selections = find_stack(self.layout.root(), &self.active_stack_id)
            .map(|tabs| unpinned_tab_selections_right(tabs, &self.active_pane_id))
            .unwrap_or_default();
        self.request_close_panes(selections, window, cx);
    }

    fn toggle_active_tab_pin(&mut self, cx: &mut Context<Self>) {
        let Some(pinned) = find_stack(self.layout.root(), &self.active_stack_id).and_then(|tabs| {
            tabs.tabs()
                .iter()
                .find(|tab| tab.id() == &self.active_pane_id)
                .map(DockTab::is_pinned)
        }) else {
            return;
        };
        if self.layout.apply(&DockCommand::PinTab {
            selection: DockTabSelection::new(
                self.active_stack_id.clone(),
                self.active_pane_id.clone(),
            ),
            pinned: !pinned,
        }) {
            self.status = SharedString::from(if pinned { "Unpinned tab" } else { "Pinned tab" });
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn close_stack(
        &mut self,
        selection: &DockStackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stack_id = selection.stack_id().clone();
        let pane_ids = self
            .panes
            .iter()
            .filter(|pane| {
                stack_contains_tab(self.layout.root(), stack_id.as_ref(), pane.id.as_ref())
            })
            .map(|pane| pane.id.clone())
            .collect::<Vec<_>>();
        if !self.layout.close_stack(stack_id.as_ref()) {
            self.status = SharedString::from("Pinned terminal stack cannot be closed");
            cx.notify();
            return;
        }
        for pane_id in pane_ids {
            if let Some(index) = self.panes.iter().position(|pane| pane.id == pane_id) {
                if let Some(session) = &mut self.panes[index].session {
                    let _ = session.terminate();
                }
                self.panes.remove(index);
            }
        }
        self.sync_active_dock_selection();
        self.status = SharedString::from("Closed terminal stack");
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn select_tab(
        &mut self,
        selection: &DockTabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layout
            .select_tab(selection.stack_id().as_ref(), selection.tab_id().as_ref());
        self.active_stack_id = selection.stack_id().clone();
        self.active_pane_id = selection.tab_id().clone();
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            pane.status.dirty = false;
        }
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn apply_dock_command(
        &mut self,
        command: &DockCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            DockCommand::SelectTab(selection) => self.select_tab(selection, window, cx),
            DockCommand::CloseTab(selection) => self.close_pane(selection, window, cx),
            DockCommand::CloseStack(selection) => self.close_stack(selection, window, cx),
            _ => {
                let changed = self.layout.apply(command);
                if changed {
                    self.sync_active_dock_selection();
                    self.status = SharedString::from("Updated terminal dock layout");
                    self.mark_structure_changed();
                    cx.notify();
                }
            }
        }
    }

    fn accept_cross_window_tab(
        &mut self,
        source_workspace: Option<u64>,
        payload: &DockDragPayload,
        target: &DockDropTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return false;
        }

        let (target_stack_id, target_zone) =
            if find_stack(self.layout.root(), &target.stack_id).is_some() {
                (target.stack_id.clone(), target.zone)
            } else if find_stack(self.layout.root(), &self.active_stack_id).is_some() {
                (self.active_stack_id.clone(), DockDropZone::Center)
            } else {
                return false;
            };
        let current_id = cx.entity().entity_id();
        let workspaces = WORKSPACE_REGISTRY.with(|registry| registry.borrow().clone());
        let mut moved = None;
        for workspace in workspaces {
            let Some(entity) = workspace.upgrade() else {
                continue;
            };
            if entity.entity_id() == current_id {
                continue;
            }
            let source = entity.read(cx);
            let contains_tab = source_workspace.is_none_or(|id| source.workspace_drag_id == id)
                && source.panes.iter().any(|pane| pane.id == payload.tab_id);
            if !contains_tab {
                continue;
            }
            let extracted = entity.update(cx, |source, cx| {
                if source.panes.len() <= 1 {
                    source.status = SharedString::from(
                        "Move another tab first; a window must retain one terminal",
                    );
                    cx.notify();
                    return None;
                }
                let tab = find_stack(source.layout.root(), &payload.stack_id)?
                    .tabs()
                    .iter()
                    .find(|tab| tab.id() == &payload.tab_id)?
                    .clone();
                if !source
                    .layout
                    .apply(&DockCommand::CloseTab(DockTabSelection::new(
                        payload.stack_id.clone(),
                        payload.tab_id.clone(),
                    )))
                {
                    return None;
                }
                let pane_index = source
                    .panes
                    .iter()
                    .position(|pane| pane.id == payload.tab_id)?;
                let pane = source.panes.remove(pane_index);
                source.focus_subscriptions.remove(&payload.tab_id);
                source.sync_active_dock_selection();
                source.status = SharedString::from("Moved terminal to another window");
                source.mark_structure_changed();
                cx.notify();
                Some(CrossWindowTab {
                    pane,
                    pinned: tab.is_pinned(),
                })
            });
            if let Some(tab) = extracted {
                moved = Some((entity, tab));
                break;
            }
        }
        let Some((source_entity, mut moved)) = moved else {
            return false;
        };
        let pane_id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let tab = DockTab::new(
            pane_id.clone(),
            moved.pane.title.clone(),
            moved.pane.shell.clone(),
        )
        .pinned(moved.pinned);
        let fallback_tab = tab.clone();
        let mut inserted = match target_zone {
            DockDropZone::Center => self.layout.insert_tab(&target_stack_id, tab),
            zone => self.layout.split_stack_with_tab(
                &target_stack_id,
                match zone {
                    DockDropZone::Left => DockPlacement::Left,
                    DockDropZone::Right => DockPlacement::Right,
                    DockDropZone::Top => DockPlacement::Top,
                    DockDropZone::Bottom => DockPlacement::Bottom,
                    DockDropZone::Center => return false,
                },
                {
                    let stack_id = SharedString::from(format!("split-{}", self.next_stack));
                    self.next_stack += 1;
                    stack_id
                },
                tab,
            ),
        };
        if !inserted {
            inserted = self.layout.insert_tab(&self.active_stack_id, fallback_tab);
            self.status = SharedString::from(
                "The requested drop zone disappeared; moved terminal to the active pane",
            );
        }
        if !inserted {
            let rollback_tab = DockTab::new(
                moved.pane.id.clone(),
                moved.pane.title.clone(),
                moved.pane.shell.clone(),
            )
            .pinned(moved.pinned);
            source_entity.update(cx, |source, cx| {
                let restored = source
                    .layout
                    .insert_tab(&payload.stack_id, rollback_tab.clone())
                    || source
                        .layout
                        .insert_tab(&source.active_stack_id, rollback_tab);
                if restored {
                    source.panes.push(moved.pane);
                    source.status = SharedString::from(
                        "The destination changed before the drop; kept terminal in this window",
                    );
                    source.sync_active_dock_selection();
                    source.mark_structure_changed();
                    cx.notify();
                }
            });
            self.status = SharedString::from("The destination could not accept the terminal");
            return false;
        }
        moved.pane.id = pane_id.clone();
        moved.pane.focus = cx.focus_handle();
        moved.pane.input_state = cx.new(|_| TerminalInputState::new());
        if let Some(session) = &mut moved.pane.session {
            session.set_output_notifier(pty_notifier(&self.output_events));
        }
        self.panes.push(moved.pane);
        if let Some(stack_id) = find_tab_stack(self.layout.root(), &pane_id) {
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id;
            let _ = self
                .layout
                .select_tab(&self.active_stack_id, &self.active_pane_id);
        }
        true
    }

    fn sync_active_dock_selection(&mut self) {
        if let Some(stack_id) = self.layout.focused_stack_id().cloned()
            && let Some(tab_id) = active_tab_id(self.layout.root(), &stack_id)
        {
            self.active_stack_id = stack_id;
            self.active_pane_id = tab_id;
            return;
        }
        if let Some(pane_id) = self
            .panes
            .iter()
            .find(|pane| pane.id == self.active_pane_id)
            .or_else(|| self.panes.first())
            .map(|pane| pane.id.clone())
            && let Some(stack_id) = find_tab_stack(self.layout.root(), &pane_id)
        {
            let _ = self.layout.focus_stack(&stack_id);
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id;
        }
    }

    fn active_pane(&self) -> Option<&TerminalPane> {
        self.panes
            .iter()
            .find(|pane| pane.id == self.active_pane_id)
    }

    fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some(closed) = self.closed_tabs.pop_front() else {
            self.status = SharedString::from("No recently closed terminal");
            cx.notify();
            return;
        };
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let mut pane = Self::create_pane(
            id.clone(),
            closed.title,
            closed.shell.clone(),
            closed.working_directory,
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        pane.custom_title = closed.custom_title;
        self.layout.insert_tab(
            &self.active_stack_id,
            DockTab::new(id.clone(), pane.title.clone(), pane.shell.clone()),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.status = SharedString::from("Reopened closed terminal");
        self.mark_structure_changed();
        cx.notify();
    }

    fn mark_structure_changed(&mut self) {
        self.autosave_deadline =
            Some(Instant::now() + Duration::from_millis(self.settings.autosave_delay_ms));
    }

    fn autosave_if_due(&mut self) -> bool {
        if self
            .autosave_deadline
            .is_none_or(|deadline| Instant::now() < deadline)
        {
            return false;
        }
        self.autosave_deadline = None;
        if self.workspace_lock.is_none() {
            return false;
        }
        match write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot()) {
            Ok(_) => {
                if self.status.starts_with("Workspace autosave failed:") {
                    self.status = SharedString::default();
                }
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace autosave failed: {error}"));
            }
        }
        true
    }

    fn launch_target(&self, command: WorkspaceCommand) -> Option<(&str, &str)> {
        match command {
            WorkspaceCommand::ReopenClosedTab => self
                .closed_tabs
                .front()
                .map(|pane| (pane.id.as_str(), pane.shell.as_str())),
            WorkspaceCommand::SplitRight
            | WorkspaceCommand::SplitDown
            | WorkspaceCommand::DuplicateTab
            | WorkspaceCommand::RestartTerminal => self
                .active_pane()
                .map(|pane| (pane.id.as_str(), pane.shell.as_str())),
            _ => None,
        }
    }

    fn confirm_pane_launch(&self, shell: &str) -> bool {
        if let Some(id) = shell.strip_prefix("task:") {
            return self
                .settings
                .task_profiles
                .iter()
                .any(|profile| profile.id == id && profile.confirm_before_run);
        }
        // Snapshot metadata can name an arbitrary executable. Splitting or
        // reopening a tab must not implicitly run that command.
        shell != "default"
            && shell != self.settings.default_profile
            && !self
                .shell_profiles
                .iter()
                .any(|profile| profile.id().as_ref() == shell)
    }

    fn launch_pane(
        &mut self,
        command: WorkspaceCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            WorkspaceCommand::SplitRight => self.split_active(DockPlacement::Right, window, cx),
            WorkspaceCommand::SplitDown => self.split_active(DockPlacement::Bottom, window, cx),
            WorkspaceCommand::DuplicateTab => self.duplicate_active_tab(window, cx),
            WorkspaceCommand::RestartTerminal => self.restart_active(cx),
            WorkspaceCommand::ReopenClosedTab => self.reopen_closed_tab(cx),
            _ => return,
        }
        self.focus_active_terminal_next_frame(window, cx);
    }

    fn execute_command(&mut self, command_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let invoked_from_command_surface = self.palette_open || self.toolbar_menu.is_some();
        self.palette_open = false;
        self.toolbar_menu = None;
        if self.route_local_command(command_id, window, cx) {
            return;
        }
        if let Some(profile_id) = command_id.strip_prefix("shell:") {
            self.add_terminal(profile_id, window, cx);
            return;
        }
        if let Some(profile_id) = command_id.strip_prefix("ssh:") {
            self.open_remote(profile_id, false, cx);
            self.focus_active_terminal_next_frame(window, cx);
            return;
        }
        if let Some(profile_id) = command_id.strip_prefix("sftp:") {
            self.open_sftp_browser(profile_id, cx);
            return;
        }
        if let Some(profile_id) = command_id.strip_prefix("sftp-terminal:") {
            self.open_remote(profile_id, true, cx);
            self.focus_active_terminal_next_frame(window, cx);
            return;
        }
        if let Some(profile_id) = command_id.strip_prefix("task:") {
            let Some(profile) = self
                .settings
                .task_profiles
                .iter()
                .find(|profile| profile.id == profile_id)
            else {
                self.status = SharedString::from(format!("Task profile not found: {profile_id}"));
                cx.notify();
                return;
            };
            if profile.confirm_before_run {
                self.pending_confirmation = Some(PendingConfirmation::RunTask(profile_id.into()));
                cx.notify();
            } else {
                self.run_task(profile_id, window, cx);
            }
            return;
        }
        if let Some(template_id) = command_id.strip_prefix("template:") {
            if self
                .settings
                .workspace_templates
                .iter()
                .any(|template| template.id == template_id)
            {
                self.pending_confirmation =
                    Some(PendingConfirmation::LaunchTemplate(template_id.into()));
            } else {
                self.status =
                    SharedString::from(format!("Workspace template not found: {template_id}"));
            }
            cx.notify();
            return;
        }
        if let Some(workspace_id) = command_id.strip_prefix("named:") {
            if self
                .settings
                .named_workspaces
                .iter()
                .any(|workspace| workspace.id == workspace_id)
            {
                self.pending_confirmation =
                    Some(PendingConfirmation::SwitchWorkspace(workspace_id.into()));
            } else {
                self.status =
                    SharedString::from(format!("Named workspace not found: {workspace_id}"));
            }
            cx.notify();
            return;
        }
        if let Some(session_name) = command_id.strip_prefix("tmux:") {
            if valid_tmux_session_name(session_name) {
                self.add_terminal(&format!("tmux:{session_name}"), window, cx);
            } else {
                self.status = SharedString::from("Invalid tmux session name");
                cx.notify();
            }
            return;
        }
        let Some(command) = WorkspaceCommand::from_id(command_id) else {
            self.status = SharedString::from(format!("Unknown command: {command_id}"));
            if invoked_from_command_surface {
                self.focus_active_terminal_next_frame(window, cx);
            }
            cx.notify();
            return;
        };
        if !command_is_available(command, self.command_availability()) {
            self.status = SharedString::from(format!(
                "{} is unavailable in the current context",
                command.title()
            ));
            if invoked_from_command_surface {
                self.focus_active_terminal_next_frame(window, cx);
            }
            cx.notify();
            return;
        }
        let restore_command_surface_focus = invoked_from_command_surface
            && !matches!(
                command,
                WorkspaceCommand::ShowPalette
                    | WorkspaceCommand::Search
                    | WorkspaceCommand::OpenSsh
                    | WorkspaceCommand::OpenLocalFiles
                    | WorkspaceCommand::OpenSftp
                    | WorkspaceCommand::QuickConnectSsh
                    | WorkspaceCommand::QuickConnectSftp
                    | WorkspaceCommand::OpenProjectDirectory
                    | WorkspaceCommand::CreateNamedWorkspace
                    | WorkspaceCommand::RenameNamedWorkspace
                    | WorkspaceCommand::ForceCloseTerminal
                    | WorkspaceCommand::ResetWorkspace
                    | WorkspaceCommand::RenameTab
                    | WorkspaceCommand::ShowAbout
                    | WorkspaceCommand::CloseWindow
                    | WorkspaceCommand::Quit
            );
        match command {
            WorkspaceCommand::ShowPalette => self.show_palette(window, cx),
            WorkspaceCommand::NewTerminal => {
                let profile = self.settings.default_profile.clone();
                self.add_terminal(&profile, window, cx);
            }
            WorkspaceCommand::NewWindow => self.open_new_window(cx),
            WorkspaceCommand::OpenLocalFiles => self.open_local_files(window, cx),
            WorkspaceCommand::SplitRight
            | WorkspaceCommand::SplitDown
            | WorkspaceCommand::DuplicateTab
            | WorkspaceCommand::RestartTerminal
            | WorkspaceCommand::ReopenClosedTab => {
                if let Some((pane_id, shell)) = self.launch_target(command)
                    && self.confirm_pane_launch(shell)
                {
                    self.pending_confirmation = Some(PendingConfirmation::LaunchPane {
                        command,
                        pane_id: pane_id.to_owned(),
                        shell: shell.to_owned(),
                    });
                    cx.notify();
                } else {
                    self.launch_pane(command, window, cx);
                }
                return;
            }
            WorkspaceCommand::ClosePane => {
                let selection = DockTabSelection::new(
                    self.active_stack_id.clone(),
                    self.active_pane_id.clone(),
                );
                self.close_pane(&selection, window, cx);
            }
            WorkspaceCommand::CloseOtherTabs => self.close_other_tabs(window, cx),
            WorkspaceCommand::CloseTabsRight => self.close_tabs_right(window, cx),
            WorkspaceCommand::TogglePinTab => self.toggle_active_tab_pin(cx),
            WorkspaceCommand::RenameTab => self.show_rename_tab(window, cx),
            WorkspaceCommand::TerminateTerminal => self.terminate_active(cx),
            WorkspaceCommand::ForceCloseTerminal => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
            WorkspaceCommand::SaveWorkspace => self.save_workspace(cx),
            WorkspaceCommand::RestoreWorkspace => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
            WorkspaceCommand::ResetWorkspace => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
            WorkspaceCommand::Search => self.show_search(window, cx),
            WorkspaceCommand::SearchNext => self.move_search(1, cx),
            WorkspaceCommand::SearchPrevious => self.move_search(-1, cx),
            WorkspaceCommand::ToggleSearchCaseSensitive => {
                self.search_options.case_sensitive = !self.search_options.case_sensitive;
                self.refresh_search_matches(cx);
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ToggleSearchWholeWord => {
                self.search_options.whole_word = !self.search_options.whole_word;
                self.refresh_search_matches(cx);
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ToggleSearchRegex => {
                self.search_options.regex = !self.search_options.regex;
                self.refresh_search_matches(cx);
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ToggleSearchSelectionOnly => {
                self.search_options.selection_only = !self.search_options.selection_only;
                self.refresh_search_matches(cx);
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ToggleSearchCommandOutput => {
                self.search_options.command_output_only = !self.search_options.command_output_only;
                self.refresh_search_matches(cx);
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ScrollToBottom => {
                if let Some(pane) = self.active_pane() {
                    pane.model.borrow_mut().scroll_to_bottom();
                }
                self.focus_active_terminal_next_frame(window, cx);
                cx.notify();
            }
            WorkspaceCommand::PreviousCommand => self.navigate_command_output(-1, cx),
            WorkspaceCommand::NextCommand => self.navigate_command_output(1, cx),
            WorkspaceCommand::OpenSsh => self.show_remote_profiles(false, window, cx),
            WorkspaceCommand::OpenSftp => self.show_remote_profiles(true, window, cx),
            WorkspaceCommand::QuickConnectSsh => {
                self.show_quick_connect(RemoteProtocol::Ssh, window, cx);
            }
            WorkspaceCommand::QuickConnectSftp => {
                self.show_quick_connect(RemoteProtocol::Sftp, window, cx);
            }
            WorkspaceCommand::OpenSshConfig => self.open_ssh_config(cx),
            WorkspaceCommand::CreateTmuxSession => {
                self.show_quick_connect(RemoteProtocol::Tmux, window, cx);
            }
            WorkspaceCommand::OpenProjectDirectory => {
                self.show_quick_connect(RemoteProtocol::Project, window, cx);
            }
            WorkspaceCommand::CreateNamedWorkspace => {
                self.show_workspace_name_prompt(WorkspaceNamePrompt::Create, window, cx);
            }
            WorkspaceCommand::RenameNamedWorkspace => {
                self.show_workspace_name_prompt(WorkspaceNamePrompt::Rename, window, cx);
            }
            WorkspaceCommand::DuplicateNamedWorkspace => self.duplicate_named_workspace(cx),
            WorkspaceCommand::ExportWorkspace => self.export_workspace(cx),
            WorkspaceCommand::ImportWorkspace => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
            WorkspaceCommand::RecoverWorkspace => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
            WorkspaceCommand::Copy => self.copy_selection(cx),
            WorkspaceCommand::Paste => self.paste_clipboard(cx),
            WorkspaceCommand::SelectAll => {
                if let Some(pane) = self.active_pane() {
                    pane.model.borrow_mut().select_all();
                    cx.notify();
                }
            }
            WorkspaceCommand::ClearSelection => {
                if let Some(pane) = self.active_pane() {
                    pane.model.borrow_mut().clear_selection();
                    cx.notify();
                }
            }
            WorkspaceCommand::ClearTerminal => self.clear_terminal(cx),
            WorkspaceCommand::SearchSelection => self.search_selection(window, cx),
            WorkspaceCommand::OpenSelectedLink => self.open_selected_link(cx),
            WorkspaceCommand::CopySelectedLink => self.copy_selected_link(cx),
            WorkspaceCommand::FocusPreviousPane => self.focus_adjacent_pane(-1, window, cx),
            WorkspaceCommand::FocusNextPane => self.focus_adjacent_pane(1, window, cx),
            WorkspaceCommand::FocusPaneLeft => {
                self.focus_directional_pane(DockAxis::Horizontal, false, window, cx)
            }
            WorkspaceCommand::FocusPaneRight => {
                self.focus_directional_pane(DockAxis::Horizontal, true, window, cx)
            }
            WorkspaceCommand::FocusPaneUp => {
                self.focus_directional_pane(DockAxis::Vertical, false, window, cx)
            }
            WorkspaceCommand::FocusPaneDown => {
                self.focus_directional_pane(DockAxis::Vertical, true, window, cx)
            }
            WorkspaceCommand::ResizePaneLeft => {
                self.resize_nearest_split(DockAxis::Horizontal, -50, cx)
            }
            WorkspaceCommand::ResizePaneRight => {
                self.resize_nearest_split(DockAxis::Horizontal, 50, cx)
            }
            WorkspaceCommand::ResizePaneUp => {
                self.resize_nearest_split(DockAxis::Vertical, -50, cx)
            }
            WorkspaceCommand::ResizePaneDown => {
                self.resize_nearest_split(DockAxis::Vertical, 50, cx)
            }
            WorkspaceCommand::BalancePanes => self.balance_panes(cx),
            WorkspaceCommand::MoveTabLeft => self.move_active_tab(-1, cx),
            WorkspaceCommand::MoveTabRight => self.move_active_tab(1, cx),
            WorkspaceCommand::MoveTabToPreviousPane => {
                self.move_active_tab_to_adjacent_stack(-1, cx)
            }
            WorkspaceCommand::MoveTabToNextPane => self.move_active_tab_to_adjacent_stack(1, cx),
            WorkspaceCommand::TogglePaneZoom => {
                self.pane_zoomed = !self.pane_zoomed;
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ToggleNavigator => {
                self.navigator_visible = !self.navigator_visible;
                self.mark_structure_changed();
                cx.notify();
            }
            WorkspaceCommand::ZoomIn => self.set_font_size(self.terminal_font_size + 1, cx),
            WorkspaceCommand::ZoomOut => {
                self.set_font_size(self.terminal_font_size.saturating_sub(1), cx)
            }
            WorkspaceCommand::ResetZoom => self.set_font_size(self.settings.terminal_font_size, cx),
            WorkspaceCommand::ShowSettings => {
                self.settings_query.clear();
                self.settings_view = Default::default();
                self.settings_search_input = Self::create_settings_search_input(String::new(), cx);
                self.info_dialog = Some(InfoDialog::Settings);
                cx.notify();
                let input = self.settings_search_input.clone();
                window.on_next_frame(move |window, cx| {
                    window.focus(&input.read(cx).focus_handle(cx), cx);
                });
            }
            WorkspaceCommand::ExportSettings => self.export_settings(cx),
            WorkspaceCommand::ImportSettings => self.import_settings(cx),
            WorkspaceCommand::ShowDiagnostics => {
                self.info_dialog = Some(InfoDialog::Diagnostics);
                cx.notify();
            }
            WorkspaceCommand::ShowAbout => {
                self.info_dialog = Some(InfoDialog::About);
                cx.notify();
            }
            WorkspaceCommand::ShowKeyboardShortcuts => {
                self.info_dialog = Some(InfoDialog::KeyboardShortcuts);
                cx.notify();
            }
            WorkspaceCommand::OpenDocumentation => {
                cx.open_url("https://github.com/shellrow/muxt#readme");
            }
            WorkspaceCommand::ReportIssue => {
                cx.open_url("https://github.com/shellrow/muxt/issues/new/choose");
            }
            WorkspaceCommand::HideApplication => cx.hide(),
            WorkspaceCommand::HideOtherApplications => cx.hide_other_apps(),
            WorkspaceCommand::MinimizeWindow => window.minimize_window(),
            WorkspaceCommand::ToggleFullScreen => window.toggle_fullscreen(),
            WorkspaceCommand::CloseWindow | WorkspaceCommand::Quit => {
                self.pending_confirmation = Some(PendingConfirmation::Command(command));
                cx.notify();
            }
        }
        if restore_command_surface_focus {
            self.focus_active_terminal_next_frame(window, cx);
        }
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let copied = self
            .active_pane()
            .is_some_and(|pane| pane.model.borrow().copy_selection_to_clipboard(cx));
        self.status = SharedString::from(if copied {
            "Copied selection"
        } else {
            "Nothing selected"
        });
        cx.notify();
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if text.len() > muxt_terminal::MAX_TERMINAL_PASTE_BYTES {
            self.status = "Paste exceeds the 1 MiB limit; paste a smaller selection".into();
            cx.notify();
            return;
        }
        let Some(pane_id) = self.active_pane().map(|pane| pane.id.clone()) else {
            return;
        };
        if paste_requires_confirmation(&text, self.settings.confirm_multiline_paste) {
            self.pending_confirmation = Some(PendingConfirmation::Paste { pane_id, text });
            cx.notify();
        } else {
            self.paste_text(&pane_id, &text, cx);
        }
    }

    fn paste_text(&mut self, pane_id: &SharedString, text: &str, cx: &mut Context<Self>) {
        // The foreground application can change paste mode while confirmation
        // is open. Encode for the original pane's current mode only on approval.
        let payload = self
            .panes
            .iter()
            .find(|pane| &pane.id == pane_id)
            .map(|pane| PaneInput {
                pane_id: pane.id.clone(),
                bytes: pane.model.borrow().paste_bytes(text),
            });
        if let Some(payload) = payload {
            self.write_input(&payload, cx);
        }
    }

    fn selected_text(&self) -> Option<String> {
        self.active_pane()
            .and_then(|pane| pane.model.borrow().selected_text())
            .filter(|text| !text.is_empty())
    }

    fn clear_terminal(&mut self, cx: &mut Context<Self>) {
        let payload = self.active_pane().map(|pane| PaneInput {
            pane_id: pane.id.clone(),
            bytes: vec![0x0c],
        });
        if let Some(payload) = payload {
            self.write_input(&payload, cx);
            self.status = SharedString::from("Cleared terminal");
            cx.notify();
        }
    }

    fn search_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.selected_text() else {
            self.status = SharedString::from("Nothing selected");
            cx.notify();
            return;
        };
        let query = query.chars().take(4096).collect::<String>();
        self.update_search_query(&query, cx);
        self.search_deadline = None;
        self.search_input = Self::create_search_input(query, cx);
        self.refresh_search_matches(cx);
        self.reveal_current_search_match(cx);
        self.show_search(window, cx);
    }

    fn open_selected_link(&mut self, cx: &mut Context<Self>) {
        let target = self.active_link_target();
        let working_directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.as_deref());
        match target {
            Some(target) if validated_http_url(&target).is_some() => {
                let url = validated_http_url(&target).unwrap_or_default();
                cx.open_url(&url);
                self.status = SharedString::from("Opened selected link");
            }
            Some(target) if validated_mailto_url(&target).is_some() => {
                self.pending_confirmation =
                    validated_mailto_url(&target).map(PendingConfirmation::OpenLink);
            }
            Some(target) if validated_file_url(&target, working_directory).is_some() => {
                self.pending_confirmation = validated_file_url(&target, working_directory)
                    .map(PendingConfirmation::OpenLink);
            }
            None => {
                self.status =
                    SharedString::from("Invalid link: select one complete URL or file path first");
            }
            Some(_) => {
                self.status = SharedString::from("Invalid or unavailable external target");
            }
        }
        cx.notify();
    }

    fn copy_selected_link(&mut self, cx: &mut Context<Self>) {
        let target = self.active_link_target();
        let working_directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.as_deref());
        match target {
            Some(target)
                if validated_http_url(&target).is_some()
                    || validated_mailto_url(&target).is_some()
                    || validated_file_url(&target, working_directory).is_some() =>
            {
                cx.write_to_clipboard(ClipboardItem::new_string(target));
                self.status = SharedString::from("Copied selected link");
            }
            _ => {
                self.status =
                    SharedString::from("Invalid link: select one complete URL or file path first");
            }
        }
        cx.notify();
    }

    fn activate_osc_link(&mut self, link: &PaneLink, cx: &mut Context<Self>) {
        if let Some(url) = validated_http_url(&link.uri) {
            cx.open_url(&url);
            self.status = SharedString::from("Opened terminal link");
        } else if let Some(url) = validated_mailto_url(&link.uri) {
            self.pending_confirmation = Some(PendingConfirmation::OpenLink(url));
        } else if let Some(url) = validated_file_url(
            &link.uri,
            self.active_pane()
                .and_then(|pane| pane.working_directory.as_deref()),
        ) {
            self.pending_confirmation = Some(PendingConfirmation::OpenLink(url));
        } else {
            self.status = SharedString::from(
                "Invalid link: only HTTP, HTTPS, and confirmed mail or file targets are supported",
            );
        }
        cx.notify();
    }

    fn active_link_target(&self) -> Option<String> {
        self.hovered_link
            .as_ref()
            .filter(|link| link.pane_id == self.active_pane_id)
            .map(|link| link.uri.to_string())
            .or_else(|| self.selected_text())
    }

    fn update_hovered_link(&mut self, hover: &PaneLinkHover, cx: &mut Context<Self>) {
        let next = hover.uri.as_ref().map(|uri| PaneLink {
            pane_id: hover.pane_id.clone(),
            uri: uri.clone(),
        });
        if self
            .hovered_link
            .as_ref()
            .map(|link| (&link.pane_id, &link.uri))
            != next.as_ref().map(|link| (&link.pane_id, &link.uri))
        {
            self.hovered_link = next;
            cx.notify();
        }
    }

    fn focus_adjacent_pane(&mut self, direction: i8, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_stack_id.clone();
        if self.layout.focus_adjacent_stack(&current, direction) {
            self.sync_active_dock_selection();
            if let Some(pane) = self.active_pane() {
                window.focus(&pane.focus, cx);
            }
            cx.notify();
        }
    }

    fn resize_nearest_split(&mut self, axis: DockAxis, delta: i16, cx: &mut Context<Self>) {
        let Some((path, ratio)) =
            nearest_split_for_stack(self.layout.root(), &self.active_stack_id, axis, Vec::new())
        else {
            self.status = SharedString::from("No matching pane boundary to resize");
            cx.notify();
            return;
        };
        let ratio = (i32::from(ratio) + i32::from(delta)).clamp(10, 990) as u16;
        if resize_layout_at_path(&mut self.layout, &path, ratio) {
            self.status = SharedString::from("Resized terminal panes");
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn focus_directional_pane(
        &mut self,
        axis: DockAxis,
        toward_second: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stack_id) = directional_stack_neighbor(
            self.layout.root(),
            &self.active_stack_id,
            axis,
            toward_second,
        ) else {
            self.status = SharedString::from("No terminal pane in that direction");
            cx.notify();
            return;
        };
        if self.layout.focus_stack(&stack_id) {
            self.sync_active_dock_selection();
            self.focus_active_terminal_next_frame(window, cx);
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn balance_panes(&mut self, cx: &mut Context<Self>) {
        if balance_layout_splits(&mut self.layout) {
            self.status = SharedString::from("Balanced terminal panes");
            self.mark_structure_changed();
            cx.notify();
        } else {
            self.status = SharedString::from("No split panes to balance");
            cx.notify();
        }
    }

    fn move_active_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.layout.apply(&DockCommand::MoveTab {
            stack_id: self.active_stack_id.clone(),
            tab_id: self.active_pane_id.clone(),
            delta,
        }) {
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn move_active_tab_to_adjacent_stack(&mut self, direction: i8, cx: &mut Context<Self>) {
        if self.layout.apply(&DockCommand::MoveTabToAdjacentStack {
            stack_id: self.active_stack_id.clone(),
            tab_id: self.active_pane_id.clone(),
            direction,
        }) {
            if let Some(stack_id) = find_tab_stack(self.layout.root(), &self.active_pane_id) {
                self.active_stack_id = stack_id;
                let _ = self
                    .layout
                    .select_tab(&self.active_stack_id, &self.active_pane_id);
            }
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn move_navigator_tab(&mut self, target_pane_id: &str, cx: &mut Context<Self>) {
        let Some(source_pane_id) = self.navigator_drag_pane.clone() else {
            return;
        };
        if source_pane_id.as_ref() == target_pane_id {
            return;
        }
        let Some(source_stack) = find_tab_stack(self.layout.root(), &source_pane_id) else {
            return;
        };
        let Some(target_stack) = find_tab_stack(self.layout.root(), target_pane_id) else {
            return;
        };
        let changed = if source_stack == target_stack {
            let Some((source_index, target_index)) = find_stack_tab_indices(
                self.layout.root(),
                &source_stack,
                &source_pane_id,
                target_pane_id,
            ) else {
                return;
            };
            self.layout.apply(&DockCommand::MoveTab {
                stack_id: source_stack.clone(),
                tab_id: source_pane_id.clone(),
                delta: target_index as isize - source_index as isize,
            })
        } else {
            self.layout.move_tab_to_stack(
                source_stack.as_ref(),
                source_pane_id.as_ref(),
                target_stack.as_ref(),
            )
        };
        if changed {
            self.active_stack_id = target_stack;
            self.active_pane_id = source_pane_id;
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn set_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        self.terminal_font_size = size.clamp(8, 48);
        self.mark_structure_changed();
        cx.notify();
    }

    fn open_new_window(&mut self, cx: &mut Context<Self>) {
        if cx
            .default_global::<WorkspaceRegistry>()
            .0
            .iter()
            .filter(|entry| entry.upgrade().is_some())
            .count()
            >= 4
        {
            self.status = "Window limit: close a window before opening another (4 maximum)".into();
            cx.notify();
            return;
        }

        let settings = self.settings.clone();
        let snapshot_path = match independent_window_snapshot_path() {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not allocate independent window storage: {error}"
                ));
                cx.notify();
                return;
            }
        };
        let options = WindowOptions {
            window_min_size: Some(size(px(320.), px(240.))),
            window_bounds: Some(initial_window_bounds(1120., 720., cx)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Muxt".into()),
                appears_transparent: cfg!(target_os = "windows"),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            let app = cx.new(|cx| TerminalWorkspace::new(settings, None, snapshot_path, cx));
            if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
                window.on_next_frame(move |window, cx| window.focus(&focus, cx));
            }
            install_window_close_handler(&app, window, cx);
            cx.new(|cx| Root::new(app, window, cx))
        }) {
            Ok(_) => self.status = SharedString::from("Opened a new window"),
            Err(error) => {
                self.status = SharedString::from(format!("Could not open a new window: {error}"));
            }
        }
        cx.notify();
    }

    fn launch_workspace_template(&mut self, template_id: &str, cx: &mut Context<Self>) {
        let Some(template) = self
            .settings
            .workspace_templates
            .iter()
            .find(|template| template.id == template_id)
            .cloned()
        else {
            self.status =
                SharedString::from(format!("Workspace template not found: {template_id}"));
            cx.notify();
            return;
        };
        let directory = match resolve_project_directory_path(&template.project_directory) {
            Ok(directory) => directory,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not launch workspace template {}: {error}",
                    template.label
                ));
                cx.notify();
                return;
            }
        };
        self.open_project_window(directory, template.profiles, Some(template.label), cx);
    }

    fn open_project_window(
        &mut self,
        directory: PathBuf,
        profiles: Vec<String>,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if cx
            .default_global::<WorkspaceRegistry>()
            .0
            .iter()
            .filter(|entry| entry.upgrade().is_some())
            .count()
            >= 4
        {
            self.status = "Window limit: close a window before opening another (4 maximum)".into();
            cx.notify();
            return;
        }

        let settings = self.settings.clone();
        let snapshot_path = match independent_window_snapshot_path() {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not allocate project workspace storage: {error}"
                ));
                cx.notify();
                return;
            }
        };
        let title = label.unwrap_or_else(|| {
            directory
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map_or_else(|| "Project".to_string(), str::to_string)
        });
        let window_title = format!("{title} — Muxt");
        let options = WindowOptions {
            window_min_size: Some(size(px(320.), px(240.))),
            window_bounds: Some(initial_window_bounds(1120., 720., cx)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(window_title.into()),
                appears_transparent: cfg!(target_os = "windows"),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            let app = cx.new(|cx| {
                TerminalWorkspace::initialize(
                    settings,
                    None,
                    snapshot_path,
                    Some((&directory, &profiles)),
                    cx,
                )
            });
            if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
                window.on_next_frame(move |window, cx| window.focus(&focus, cx));
            }
            install_window_close_handler(&app, window, cx);
            cx.new(|cx| Root::new(app, window, cx))
        }) {
            Ok(_) => self.status = SharedString::from(format!("Opened project {title}")),
            Err(error) => {
                self.status = SharedString::from(format!("Could not open project window: {error}"));
            }
        }
        cx.notify();
    }

    fn configure_project(
        &mut self,
        directory: &Path,
        configured_profiles: &[String],
        cx: &mut Context<Self>,
    ) {
        if configured_profiles.len() > 16 {
            self.status = "Project exceeds the 16-pane limit".into();
            cx.notify();
            return;
        }

        let profiles = if configured_profiles.is_empty() {
            vec![self.settings.default_profile.clone()]
        } else {
            configured_profiles.to_vec()
        };
        debug_assert!(self.panes.is_empty());
        let mut tabs = Vec::with_capacity(profiles.len());
        for (offset, profile) in profiles.iter().enumerate() {
            let index = offset + 1;
            let id = SharedString::from(format!("terminal-{index}"));
            let title = terminal_title(profile, Some(index), &self.shell_profiles);
            let pane = Self::create_pane(
                id.clone(),
                title.clone(),
                profile.clone(),
                Some(directory.to_path_buf()),
                PaneServices {
                    shell_profiles: &self.shell_profiles,
                    ssh_profiles: &self.ssh_profiles,
                    task_profiles: &self.settings.task_profiles,
                    shell_arguments: &self.settings.shell_arguments,
                    shell_environment: &self.settings.shell_environment,
                    login_shell: self.settings.login_shell,
                    output_events: &self.output_events,
                    scrollback_lines: self.settings.scrollback_lines,
                    ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
                },
                cx,
            );
            tabs.push(DockTab::new(id, title, profile.clone()));
            self.panes.push(pane);
        }
        let stack_id = SharedString::from("main");
        self.layout = DockLayout::new(DockNode::Tabs(DockTabs::new(stack_id.clone(), tabs)));
        self.active_stack_id = stack_id;
        self.active_pane_id = SharedString::from("terminal-1");
        self.next_pane = profiles.len() + 1;
        self.next_stack = 2;
        self.status = SharedString::from(format!("Project workspace: {}", directory.display()));
        self.mark_structure_changed();
    }

    fn show_workspace_name_prompt(
        &mut self,
        prompt: WorkspaceNamePrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_name_value = if prompt == WorkspaceNamePrompt::Rename {
            self.active_named_workspace()
                .map_or_else(String::new, |workspace| workspace.label.clone())
        } else {
            String::new()
        };
        self.workspace_name_input =
            Self::create_workspace_name_input(self.workspace_name_value.clone(), cx);
        self.workspace_name_prompt = Some(prompt);
        cx.notify();
        self.workspace_name_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn active_named_workspace(&self) -> Option<&NamedWorkspace> {
        self.settings.named_workspaces.iter().find(|workspace| {
            named_workspace_snapshot_path(&workspace.id)
                .is_ok_and(|path| path == self.snapshot_path)
        })
    }

    fn commit_workspace_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.workspace_name_prompt else {
            return;
        };
        let label = self.workspace_name_value.trim();
        if label.is_empty() || label.chars().count() > 128 || label.chars().any(char::is_control) {
            self.status =
                SharedString::from("Workspace name must contain 1-128 printable characters");
            cx.notify();
            return;
        }
        match prompt {
            WorkspaceNamePrompt::Create => self.create_named_workspace(label.to_string(), cx),
            WorkspaceNamePrompt::Rename => {
                self.rename_named_workspace(label.to_string());
                self.persist_settings();
            }
        }
        self.workspace_name_prompt = None;
        self.refresh_application_menus(cx);
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn create_named_workspace(&mut self, label: String, cx: &mut Context<Self>) {
        match self.register_workspace(&label, &self.snapshot()) {
            Ok(()) => self.status = SharedString::from(format!("Created workspace {label}")),
            Err(error) => {
                self.status = SharedString::from(format!("Could not create workspace: {error:#}"))
            }
        }
        cx.notify();
    }

    fn register_workspace(
        &mut self,
        label: &str,
        snapshot: &TerminalWorkspaceSnapshot,
    ) -> anyhow::Result<()> {
        let mut settings = self.settings.clone();
        let (id, path) = available_workspace_path(label, &settings.named_workspaces)?;
        settings.named_workspaces.push(NamedWorkspace {
            id,
            label: label.to_owned(),
            last_opened_ms: unix_timestamp_ms(),
        });
        settings.validate()?;
        let index = settings_path()?;
        if self.workspace_lock.is_some() {
            write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())?;
        }
        let lock = create_workspace_snapshot(&path, snapshot)?;
        if let Err(error) = settings.write(&index) {
            // A directory sync failure may occur after either rename. Preserve the file.
            anyhow::bail!(
                "could not update settings: {error}. Snapshot retained at {}",
                path.display()
            );
        }
        self.settings = settings;
        self.settings_modified = index.metadata().and_then(|m| m.modified()).ok();
        self.workspace_lock = Some(lock);
        self.snapshot_path = path;
        self.autosave_deadline = None;
        Ok(())
    }

    fn rename_named_workspace(&mut self, label: String) {
        let Some(id) = self
            .active_named_workspace()
            .map(|workspace| workspace.id.clone())
        else {
            self.status = SharedString::from("The active window is not a named workspace");
            return;
        };
        if let Some(workspace) = self
            .settings
            .named_workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
        {
            workspace.label = label.clone();
            self.status = SharedString::from(format!("Renamed workspace to {label}"));
        }
    }

    fn duplicate_named_workspace(&mut self, cx: &mut Context<Self>) {
        let label = self.active_named_workspace().map_or_else(
            || "Workspace Copy".to_string(),
            |workspace| format!("{} Copy", workspace.label),
        );
        self.create_named_workspace(label, cx);
        self.refresh_application_menus(cx);
    }

    fn switch_named_workspace(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        let Some(label) = self
            .settings
            .named_workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
            .map(|workspace| workspace.label.clone())
        else {
            self.status = SharedString::from(format!("Named workspace not found: {workspace_id}"));
            return;
        };
        let path = match named_workspace_snapshot_path(workspace_id) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Could not switch workspace: {error}"));
                return;
            }
        };
        if path == self.snapshot_path {
            self.status = SharedString::from(format!("Workspace {label} is already active"));
            return;
        }
        if self.workspace_lock.is_some()
            && let Err(error) = write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())
        {
            self.status = SharedString::from(format!("Could not save current workspace: {error}"));
            return;
        }
        let lock = match acquire_workspace_lock(&path) {
            Ok(lock) => lock,
            Err(error) => {
                self.status = SharedString::from(format!("Could not switch workspace: {error}"));
                return;
            }
        };
        let snapshot = match read_workspace_snapshot_from(&path) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.status =
                    SharedString::from(format!("Could not read workspace {label}: {error}"));
                return;
            }
        };
        self.workspace_lock = Some(lock);
        self.snapshot_path = path;
        if let Err(error) = self.restore_snapshot(snapshot, cx) {
            self.status =
                SharedString::from(format!("Could not restore workspace {label}: {error}"));
            return;
        }
        if let Some(workspace) = self
            .settings
            .named_workspaces
            .iter_mut()
            .find(|workspace| workspace.id == workspace_id)
        {
            workspace.last_opened_ms = unix_timestamp_ms();
        }
        self.status = SharedString::from(format!("Switched to workspace {label}"));
        self.persist_settings();
        self.refresh_application_menus(cx);
        cx.notify();
    }

    fn export_workspace(&mut self, cx: &mut Context<Self>) {
        match serde_json::to_string_pretty(&self.snapshot()) {
            Ok(snapshot) => {
                cx.write_to_clipboard(ClipboardItem::new_string(snapshot));
                self.status = SharedString::from("Copied workspace snapshot");
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace export failed: {error}"));
            }
        }
        cx.notify();
    }

    fn import_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(source) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.status = SharedString::from("Workspace import failed: clipboard has no text");
            return;
        };
        if source.len() as u64 > storage::MAX_STATE_BYTES {
            self.status = "Workspace import failed: clipboard exceeds the 8 MiB limit".into();
            cx.notify();
            return;
        }
        let snapshot = serde_json::from_str::<TerminalWorkspaceSnapshot>(&source)
            .map_err(anyhow::Error::from)
            .and_then(|snapshot| {
                validate_workspace_snapshot(&snapshot)?;
                Ok(snapshot)
            });
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.status = SharedString::from(format!("Workspace import failed: {error}"));
                return;
            }
        };
        match self
            .register_workspace("Imported Workspace", &snapshot)
            .and_then(|()| self.restore_snapshot(snapshot, cx))
        {
            Ok(()) => {
                self.status = "Imported workspace".into();
                self.refresh_application_menus(cx);
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace import failed: {error:#}"))
            }
        }
        cx.notify();
    }

    fn recover_workspace_backup(&mut self, cx: &mut Context<Self>) {
        let backup = self.snapshot_path.with_extension("json.backup");
        match decode_workspace_snapshot(&backup)
            .and_then(|snapshot| self.restore_snapshot(snapshot, cx))
        {
            Ok(()) => {
                self.status = SharedString::from("Recovered workspace from atomic backup");
                self.mark_structure_changed();
            }
            Err(error) => {
                self.status =
                    SharedString::from(format!("Workspace backup recovery failed: {error}"));
            }
        }
        cx.notify();
    }

    fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = command_palette_items(
            &self.settings,
            &self.ssh_profiles,
            self.command_availability(),
        );
        self.command_palette = cx.new(|cx| {
            CommandPalette::new("muxt-command-palette", cx)
                .autofocus(true)
                .items(items)
                .max_results(24)
                .on_activate(|item, window, cx| {
                    window.dispatch_action(
                        Box::new(InvokeCommand {
                            command: item.id().to_string(),
                        }),
                        cx,
                    );
                })
                .on_dismiss(|window, cx| {
                    window.dispatch_action(Box::new(DismissPalette), cx);
                })
        });
        self.palette_open = true;
        self.command_palette
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        cx.notify();
    }

    fn dismiss_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        if let Some(pane) = self.active_pane() {
            window.focus(&pane.focus, cx);
        }
        cx.notify();
    }

    fn handle_context_menu_event(
        &mut self,
        event: &WorkspaceContextMenuEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkspaceContextMenuEvent::Open { target, anchor } => {
                let selection = match target {
                    WorkspaceContextTarget::Terminal(pane_id) => {
                        find_tab_stack(self.layout.root(), pane_id)
                            .map(|stack_id| DockTabSelection::new(stack_id, pane_id.clone()))
                    }
                    WorkspaceContextTarget::Tab(selection) => Some(selection.clone()),
                };
                if let Some(selection) = selection {
                    let _ = self
                        .layout
                        .select_tab(selection.stack_id(), selection.tab_id());
                    self.active_stack_id = selection.stack_id().clone();
                    self.active_pane_id = selection.tab_id().clone();
                    if let Some(pane) = self
                        .panes
                        .iter_mut()
                        .find(|pane| pane.id == self.active_pane_id)
                    {
                        pane.status.dirty = false;
                    }
                    self.mark_structure_changed();
                }
                self.context_menu = Some(WorkspaceContextMenuState {
                    target: target.clone(),
                    anchor: *anchor,
                });
                let focus = self.context_menu_focus.clone();
                cx.on_next_frame(window, move |this, window, cx| {
                    if this.context_menu.is_some() {
                        window.focus(&focus, cx);
                    }
                });
                cx.notify();
            }
            WorkspaceContextMenuEvent::Close => {
                self.context_menu = None;
                self.focus_active_terminal_next_frame(window, cx);
                cx.notify();
            }
        }
    }

    fn toggle_toolbar_menu(
        &mut self,
        menu: ToolbarMenuKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.search_open = false;
        self.toolbar_menu = (self.toolbar_menu != Some(menu)).then_some(menu);
        #[cfg(target_os = "windows")]
        {
            self.application_submenu = None;
        }
        self.toolbar_menu_active = None;
        if self.toolbar_menu.is_some() {
            let focus = self.toolbar_menu_focus.clone();
            cx.on_next_frame(window, move |this, window, cx| {
                if this.toolbar_menu.is_some() {
                    window.focus(&focus, cx);
                }
            });
        } else {
            self.focus_active_terminal_next_frame(window, cx);
        }
        cx.notify();
    }

    fn close_toolbar_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_menu = None;
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn dismiss_topmost_transient(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.toolbar_menu.is_some() {
            self.close_toolbar_menu(window, cx);
        } else if self.context_menu.is_some() {
            self.handle_context_menu_event(&WorkspaceContextMenuEvent::Close, window, cx);
        } else if self.palette_open {
            self.dismiss_palette(window, cx);
        } else if self.search_open {
            self.search_open = false;
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.pending_confirmation.is_some() {
            self.cancel_confirmation(window, cx);
        } else if self.profile_dialog.is_some() {
            self.cancel_profile_dialog(window, cx);
        } else if self.remote_protocol.take().is_some() {
            self.remote_value.clear();
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.workspace_name_prompt.take().is_some() {
            self.workspace_name_value.clear();
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.rename_open {
            self.rename_open = false;
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.take_sftp_prompt(window, cx).is_some() {
            return true;
        } else if self.info_dialog == Some(InfoDialog::LocalFiles) {
            self.dismiss_local_files(window, cx);
        } else if self.info_dialog == Some(InfoDialog::SftpBrowser) {
            self.close_sftp_browser(window, cx);
        } else if self.info_dialog.take().is_some() {
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else {
            return false;
        }
        true
    }

    fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_menu = None;
        self.search_open = true;
        self.invalidate_search_for_changed_pane(cx);
        cx.notify();
        cx.on_next_frame(window, |this, window, cx| {
            if this.search_open {
                let focus = this.search_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
        });
    }

    fn show_rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.active_pane().map(|pane| pane.title.to_string()) else {
            return;
        };
        self.rename_value = title.clone();
        self.rename_input = Self::create_rename_input(title, cx);
        self.rename_open = true;
        cx.notify();
        self.rename_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn commit_tab_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .rename_value
            .trim()
            .chars()
            .take(128)
            .collect::<String>();
        if title.is_empty() {
            self.status = SharedString::from("Invalid tab name: enter at least one character");
            cx.notify();
            return;
        }
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            pane.title = SharedString::from(title);
            pane.custom_title = true;
            self.rename_open = false;
            self.mark_structure_changed();
            self.status = SharedString::from("Renamed terminal tab");
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        }
    }

    fn update_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_cancel.store(true, Ordering::Release);
        self.search_pending = false;
        self.search_navigation = None;
        self.search_pane_id = self.active_pane_id.clone();
        self.search_query = query.to_string();
        self.search_index = 0;
        self.search_matches.clear();
        self.search_error = None;
        self.search_cache = SearchCacheState::default();
        self.search_deadline = Some(Instant::now() + Duration::from_millis(150));
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_deadline = None;
        }
        cx.notify();
    }

    fn refresh_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_cancel.store(true, Ordering::Release);
        self.search_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.search_cancel.clone();
        self.search_pending = false;
        let Some((pane_id, model)) = self
            .active_pane()
            .map(|pane| (pane.id.clone(), pane.model.borrow().clone()))
        else {
            self.search_matches.clear();
            self.search_cache = SearchCacheState::default();
            return;
        };
        self.search_pending = true;
        self.search_deadline = None;
        self.search_pane_id = pane_id.clone();
        let query = self.search_query.clone();
        let options = self.search_options;
        let cache = SearchCacheState {
            pane_id: pane_id.clone(),
            query: query.clone(),
            indexed_rows: model.history_len(),
            history_origin: model.history_origin(),
            reset_sequence: model.search_reset_sequence(),
            options,
        };
        let task = cx.background_executor().spawn(async move {
            let result = model.search_cancellable(&query, options.into(), 0, &cancelled);
            (result, cancelled, cache)
        });
        cx.spawn(async move |this, cx| {
            let (result, cancelled, cache) = task.await;
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.active_pane_id != cache.pane_id
                    || this.search_query != cache.query
                    || this.search_options != cache.options
                {
                    return;
                }
                // A resize can reflow every row while the worker is searching.
                // Keep pending navigation, but never select stale coordinates.
                if this.active_pane().is_some_and(|pane| {
                    pane.model.borrow().search_reset_sequence() != cache.reset_sequence
                }) {
                    this.refresh_search_matches(cx);
                    return;
                }
                this.search_pending = false;
                match result {
                    Ok(matches) => {
                        this.search_matches = matches;
                        this.search_error = None;
                    }
                    Err(error) => {
                        this.search_matches.clear();
                        this.search_error =
                            Some(SharedString::from(format!("Invalid pattern: {error}")));
                    }
                }
                this.search_cache = cache;
                if this.search_index >= this.search_matches.len() {
                    this.search_index = 0;
                }
                let navigation = std::mem::take(&mut this.search_navigation);
                if !this.search_matches.is_empty() {
                    if let Some(offset) = navigation {
                        this.search_index =
                            offset.rem_euclid(this.search_matches.len() as isize) as usize;
                    }
                    if this.search_open {
                        this.reveal_current_search_match(cx);
                    }
                }
                // Output may have arrived while the snapshot was being searched.
                if this.active_pane().is_some_and(|pane| {
                    let model = pane.model.borrow();
                    model.history_len() != this.search_cache.indexed_rows
                        || model.history_origin() != this.search_cache.history_origin
                }) {
                    this.search_deadline = Some(Instant::now() + Duration::from_millis(150));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn navigate_command_output(&mut self, direction: i8, cx: &mut Context<Self>) {
        let Some(model) = self.active_pane().map(|pane| pane.model.clone()) else {
            return;
        };
        let count = model.borrow().command_outputs().len();
        if count == 0 {
            self.status = SharedString::from(
                "No command boundaries are available; enable OSC 133 shell integration",
            );
            cx.notify();
            return;
        }
        let index = if direction < 0 {
            self.command_navigation_index
                .unwrap_or(count)
                .saturating_sub(1)
        } else {
            self.command_navigation_index
                .map_or(0, |index| index.saturating_add(1).min(count - 1))
        };
        self.command_navigation_index = Some(index);
        if model.borrow_mut().reveal_command_output(index) {
            self.status = SharedString::from(format!("Command output {} / {count}", index + 1));
        }
        cx.notify();
    }

    fn refresh_search_matches_incrementally(&mut self, cx: &mut Context<Self>) {
        let Some((pane_id, model)) = self
            .active_pane()
            .map(|pane| (pane.id.clone(), pane.model.clone()))
        else {
            self.refresh_search_matches(cx);
            return;
        };
        let model = model.borrow();
        let can_increment = !self.search_options.selection_only
            && !self.search_options.command_output_only
            && self.search_cache.pane_id == pane_id
            && self.search_cache.query == self.search_query
            && self.search_cache.options == self.search_options
            && self.search_cache.reset_sequence == model.search_reset_sequence()
            && model.history_origin() >= self.search_cache.history_origin;
        if !can_increment {
            drop(model);
            self.refresh_search_matches(cx);
            return;
        }
        let evicted = usize::try_from(
            model
                .history_origin()
                .saturating_sub(self.search_cache.history_origin),
        )
        .unwrap_or(usize::MAX);
        let stable_end = self.search_cache.indexed_rows.saturating_sub(model.rows());
        let rescan_start = stable_end.saturating_sub(evicted);
        let tail_matches = match model.search_from_with_options(
            &self.search_query,
            self.search_options.into(),
            rescan_start,
        ) {
            Ok(matches) => matches,
            Err(error) => {
                self.search_matches.clear();
                self.search_error = Some(SharedString::from(format!("Invalid pattern: {error}")));
                return;
            }
        };
        self.search_error = None;
        self.search_matches = self
            .search_matches
            .iter()
            .filter(|search_match| search_match.row >= evicted && search_match.row < stable_end)
            .map(|search_match| TerminalSearchMatch {
                row: search_match.row - evicted,
                start_column: search_match.start_column,
                end_column: search_match.end_column,
            })
            .chain(tail_matches)
            .take(MAX_WORKSPACE_SEARCH_MATCHES)
            .collect();
        self.search_cache.indexed_rows = model.history_len();
        self.search_cache.history_origin = model.history_origin();
        if self.search_index >= self.search_matches.len() {
            self.search_index = 0;
        }
    }

    fn move_search(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !self.search_open {
            return;
        }
        self.invalidate_search_for_changed_pane(cx);
        if self.search_deadline.take().is_some() {
            self.refresh_search_matches_incrementally(cx);
        }
        if self.search_pending {
            // The first forward request selects the first new result; later
            // requests move relative to it, including changes in direction.
            self.search_navigation = Some(self.search_navigation.map_or_else(
                || if direction >= 0 { 0 } else { -1 },
                |offset| offset.saturating_add(direction.signum()),
            ));
            cx.notify();
            return;
        }
        let count = self.search_matches.len();
        if count == 0 {
            cx.notify();
            return;
        }
        if direction >= 0 {
            self.search_index = (self.search_index + 1) % count;
        } else {
            self.search_index = (self.search_index + count - 1) % count;
        }
        self.reveal_current_search_match(cx);
    }

    fn reveal_current_search_match(&mut self, cx: &mut Context<Self>) {
        if !self.search_open || self.search_pending {
            return;
        }
        let Some(search_match) = self.search_matches.get(self.search_index).copied() else {
            return;
        };
        // Selection-only matches are already in view. Selecting a match would
        // narrow the search scope on the next edit.
        if !self.search_options.selection_only
            && let Some(pane) = self.active_pane()
        {
            pane.model.borrow_mut().reveal_search_match(search_match);
        }
        cx.notify();
    }

    fn open_remote(&mut self, profile_id: &str, sftp: bool, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            self.status = SharedString::from(format!("SSH profile not found: {profile_id}"));
            cx.notify();
            return;
        };
        let program_name = if sftp { "sftp" } else { "ssh" };
        let Some(program) = find_executable(program_name) else {
            self.status =
                SharedString::from(format!("OpenSSH `{program_name}` was not found on PATH"));
            cx.notify();
            return;
        };
        let arguments = if sftp {
            profile.sftp_command_args()
        } else {
            profile.command_args()
        };
        if !sftp && let Err(error) = ensure_local_forward_ports_available(&profile) {
            self.status = SharedString::from(format!("Could not start SSH: {error}"));
            cx.notify();
            return;
        }
        let notify = pty_notifier(&self.output_events);
        let session = LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            arguments,
            TERMINAL_COLUMNS,
            TERMINAL_ROWS,
            notify,
        );
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let protocol = if sftp { "SFTP" } else { "SSH" };
        let title = SharedString::from(format!("{protocol} {}", profile.label));
        let shell = SharedString::from(format!(
            "{}:{}",
            if sftp { "sftp" } else { "ssh" },
            profile.id
        ));
        let model = Rc::new(RefCell::new(
            TerminalModel::new(TERMINAL_COLUMNS, TERMINAL_ROWS)
                .max_scrollback(self.settings.scrollback_lines)
                .max_scrollback_bytes(16 * 1024 * 1024)
                .ambiguous_width(self.settings.ambiguous_width == 2),
        ));
        let (session, status, lifecycle) = match session {
            Ok(session) => (
                Some(session),
                TerminalTabStatus::running(),
                PaneLifecycle::Starting,
            ),
            Err(error) => {
                model
                    .borrow_mut()
                    .write(&format!("failed to start {protocol}: {error}\r\n"));
                (
                    None,
                    TerminalTabStatus::exited(-1),
                    PaneLifecycle::Failed(SharedString::from(error.to_string())),
                )
            }
        };
        let pane = TerminalPane {
            id: id.clone(),
            title: title.clone(),
            custom_title: false,
            shell: shell.clone(),
            working_directory: None,
            model,
            session,
            status,
            input_state: cx.new(|_| TerminalInputState::new()),
            focus: cx.focus_handle(),
            last_bell_sequence: 0,
            last_notification_sequence: 0,
            visual_attention_deadline: None,
            lifecycle,
            reader_closed_deadline: None,
            reconnect_attempts: 0,
            reconnect_deadline: None,
        };
        self.layout.insert_tab(
            self.active_stack_id.as_ref(),
            DockTab::new(id.clone(), title, shell),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.settings
            .recent_remote_profiles
            .retain(|recent| recent != profile_id);
        self.settings
            .recent_remote_profiles
            .insert(0, profile_id.to_string());
        self.settings.recent_remote_profiles.truncate(20);
        if let Ok(path) = settings_path()
            && let Err(error) = self.settings.write(&path)
        {
            self.log_diagnostic(
                DiagnosticLevel::Warning,
                "settings",
                &format!("Could not store recent remote profile: {error}"),
            );
        }
        self.status = SharedString::from(format!(
            "Opened {protocol} connection to {}",
            profile.destination()
        ));
        self.mark_structure_changed();
        cx.notify();
    }

    fn open_sftp_browser(&mut self, profile_id: &str, cx: &mut Context<Self>) {
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            self.status = SharedString::from(format!("SSH profile not found: {profile_id}"));
            cx.notify();
            return;
        };
        let local_path = self
            .active_pane()
            .and_then(|pane| pane.working_directory.clone())
            .or_else(current_working_directory)
            .unwrap_or_else(|| PathBuf::from("."));
        match SftpBrowserState::new(profile.id.clone(), profile.label.clone(), local_path) {
            Ok(mut browser) => {
                browser.connection_args = profile.native_sftp_args();
                self.sftp_request_cancel.store(true, Ordering::Release);
                self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
                for cancellation in self.sftp_cancellations.values() {
                    cancellation.store(true, Ordering::Release);
                }
                self.sftp_cancellations.clear();
                self.sftp_download_destinations.clear();
                self.sftp_browser_generation = self.sftp_browser_generation.wrapping_add(1);
                self.sftp_ui = sftp_ui::SftpUi::new(cx);
                self.sftp_browser = Some(browser);
                self.info_dialog = Some(InfoDialog::SftpBrowser);
                self.refresh_sftp_local(cx);
                self.refresh_sftp_browser(cx);
            }
            Err(error) => {
                self.status = SharedString::from(format!("Could not open SFTP browser: {error}"));
                cx.notify();
            }
        }
    }

    fn refresh_sftp_browser(&mut self, cx: &mut Context<Self>) {
        self.refresh_sftp_browser_with_error(None, cx);
    }

    fn refresh_sftp_browser_with_error(
        &mut self,
        mutation_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.error = Some("SSH profile changed or unavailable. Reopen the browser.".into());
            if let Ok(path) = RemotePath::parse(&self.sftp_ui.remote.view.directory) {
                browser.remote_path = path;
                browser.home_resolved = true;
            }
            self.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser.error = Some("OpenSSH `ssh` was not found on PATH".into());
            if let Ok(path) = RemotePath::parse(&self.sftp_ui.remote.view.directory) {
                browser.remote_path = path;
                browser.home_resolved = true;
            }
            self.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
            cx.notify();
            return;
        };
        browser.busy = true;
        browser.error = None;
        let resolving_home = !browser.home_resolved;
        let operation = if resolving_home {
            SftpOperation::ListHome
        } else {
            SftpOperation::List(browser.remote_path.clone())
        };
        let arguments = profile.native_sftp_args();
        self.sftp_request_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.sftp_request_cancel.clone();
        self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
        let request = self.sftp_request_sequence;
        let task = cx.background_executor().spawn(async move {
            run_sftp_batch_cancellable(
                &program,
                &arguments,
                &[operation],
                Duration::from_secs(30),
                cancelled,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|listing| {
                if resolving_home {
                    let (path, listing): (String, String) = serde_json::from_str(&listing)?;
                    Ok((Some(RemotePath::parse(&path)?), listing))
                } else {
                    Ok((None, listing))
                }
            });
            let _ = this.update(cx, |this, cx| {
                if request != this.sftp_request_sequence {
                    return;
                }
                if let Some(browser) = this.sftp_browser.as_mut() {
                    match result {
                        Ok((path, listing)) => {
                            if let Some(path) = path {
                                browser.remote_path = path;
                                browser.home_resolved = true;
                            }
                            browser.set_listing(&listing);
                            browser.error = mutation_error;
                            this.sync_sftp_explorer(sftp_explorer::Side::Remote, cx);
                        }
                        Err(error) => {
                            browser.busy = false;
                            browser.error = Some(error.to_string());
                            if let Ok(path) = RemotePath::parse(&this.sftp_ui.remote.view.directory)
                            {
                                browser.remote_path = path;
                                browser.home_resolved = true;
                            }
                            this.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_sftp_local(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        browser.local_request = browser.local_request.wrapping_add(1);
        browser.local_busy = true;
        browser.local_error = None;
        let request = browser.local_request;
        let generation = self.sftp_browser_generation;
        let path = browser.local_path.clone();
        let task = cx.background_executor().spawn(async move {
            let path = path.canonicalize()?;
            let entries = sftp::read_local_directory(&path)?;
            Ok::<_, anyhow::Error>((path, entries))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.sftp_browser_generation {
                    return;
                }
                let Some(browser) = this.sftp_browser.as_mut() else {
                    return;
                };
                if request != browser.local_request {
                    return;
                }
                browser.local_busy = false;
                match result {
                    Ok((path, entries)) => {
                        browser.local_path = path;
                        browser.local_entries = entries;
                        this.sync_sftp_explorer(sftp_explorer::Side::Local, cx);
                    }
                    Err(error) => {
                        browser.local_error = Some(error.to_string());
                        if !this.sftp_ui.local.view.directory.is_empty() {
                            browser.local_path = PathBuf::from(&this.sftp_ui.local.view.directory);
                        }
                        this.restore_sftp_explorer_path(sftp_explorer::Side::Local, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn navigate_sftp(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        if browser.busy || !browser.home_resolved {
            return;
        }
        let path = match name {
            Some(name) => browser.remote_path.join(name),
            None => Ok(browser.remote_path.parent()),
        };
        match path {
            Ok(path) => {
                browser.remote_path = path;
                self.refresh_sftp_browser(cx);
            }
            Err(error) => {
                browser.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn begin_sftp_prompt(
        &mut self,
        prompt: SftpPrompt,
        initial_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sftp_value = initial_value.clone();
        self.sftp_input = Self::create_sftp_input(initial_value, cx);
        self.sftp_prompt = Some(prompt);
        cx.notify();
        self.sftp_input.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn take_sftp_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SftpPrompt> {
        let prompt = self.sftp_prompt.take()?;
        let side = match prompt {
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_) => {
                sftp_explorer::Side::Local
            }
            SftpPrompt::Rename(_) | SftpPrompt::CreateDirectory => sftp_explorer::Side::Remote,
        };
        self.focus_sftp_explorer(side, window, cx);
        cx.notify();
        Some(prompt)
    }

    fn commit_sftp_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.take_sftp_prompt(window, cx) else {
            return;
        };
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        if matches!(
            prompt,
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_)
        ) {
            self.commit_local_sftp_prompt(prompt, cx);
            return;
        }
        let operation = match prompt {
            SftpPrompt::CreateDirectory => browser
                .remote_path
                .join(&self.sftp_value)
                .map(SftpOperation::CreateDirectory),
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_) => return,
            SftpPrompt::Rename(from) => browser
                .remote_path
                .join(&self.sftp_value)
                .map(|to| SftpOperation::Rename { from, to }),
        };
        match operation {
            Ok(operation) => self.run_sftp_mutation(operation, cx),
            Err(error) => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.error = Some(error.to_string());
                }
                cx.notify();
            }
        }
    }

    fn run_sftp_mutation(&mut self, operation: SftpOperation, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.error = Some("SSH profile changed or unavailable. Reopen the browser.".into());
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser.error = Some("OpenSSH `ssh` was not found on PATH".into());
            cx.notify();
            return;
        };
        browser.busy = true;
        browser.error = None;
        let arguments = profile.native_sftp_args();
        self.sftp_request_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.sftp_request_cancel.clone();
        self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
        let request = self.sftp_request_sequence;
        let task = cx.background_executor().spawn(async move {
            run_sftp_batch_cancellable(
                &program,
                &arguments,
                &[operation],
                Duration::from_secs(60),
                cancelled,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if request != this.sftp_request_sequence {
                    return;
                }
                this.refresh_sftp_browser_with_error(
                    result.err().map(|error| error.to_string()),
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_sftp_uploads(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from("Upload")),
        });
        cx.spawn(async move |this, cx| {
            let selection = receiver.await;
            let _ = this.update(cx, |this, cx| match selection {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        this.queue_sftp_upload(path, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => {
                    this.status = SharedString::from(format!("File picker failed: {error}"));
                    cx.notify();
                }
                Err(error) => {
                    this.status = SharedString::from(format!("File picker closed: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose_sftp_local_directory(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from("Choose Download Folder")),
        });
        cx.spawn(async move |this, cx| {
            let selection = receiver.await;
            let _ = this.update(cx, |this, cx| match selection {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        match path.canonicalize() {
                            Ok(path) if path.is_dir() => {
                                if let Some(browser) = this.sftp_browser.as_mut() {
                                    browser.local_path = path;
                                }
                                this.refresh_sftp_local(cx);
                            }
                            Ok(_) => {
                                this.status = SharedString::from(
                                    "The selected download destination is not a directory",
                                );
                            }
                            Err(error) => {
                                this.status = SharedString::from(format!(
                                    "Download destination is unavailable: {error}"
                                ));
                            }
                        }
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => {
                    this.status = SharedString::from(format!("Folder picker failed: {error}"));
                    cx.notify();
                }
                Err(error) => {
                    this.status = SharedString::from(format!("Folder picker closed: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn queue_sftp_upload(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        if !browser.home_resolved || browser.busy {
            return;
        }
        let Some(name) = local.file_name().and_then(|name| name.to_str()) else {
            self.status = SharedString::from("Upload file name is not valid UTF-8");
            if let Some(browser) = &mut self.sftp_browser {
                browser.error = Some(self.status.to_string());
            }
            cx.notify();
            return;
        };
        let name = if browser.transfer_decision == TransferDecision::Rename
            && browser.entries.iter().any(|entry| entry.name == name)
        {
            unique_remote_name(name, &browser.entries)
        } else {
            name.to_string()
        };
        let remote = match browser.remote_path.join(&name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Upload path is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        let directory = local
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir());
        let total = if directory {
            None
        } else {
            local.metadata().ok().map(|metadata| metadata.len())
        };
        let operation = if directory {
            SftpOperation::UploadDirectory { local, remote }
        } else {
            SftpOperation::Upload { local, remote }
        };
        self.enqueue_sftp_transfer(operation, browser.transfer_decision, total, None, cx);
    }

    fn queue_sftp_download(&mut self, name: &str, size: u64, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        let remote = match browser.remote_path.join(name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Download path is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        let requested = match sftp::local_download_destination(&browser.local_path, name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Download name is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        if browser
            .entries
            .iter()
            .any(|entry| entry.name == name && entry.directory && !entry.symlink)
        {
            let target = if browser.transfer_decision == TransferDecision::Rename {
                sftp::unique_directory_target(&requested)
            } else {
                sftp::local_directory_target(&requested)
            };
            match target {
                Ok(local) => self.enqueue_sftp_transfer(
                    SftpOperation::DownloadDirectory { remote, local },
                    browser.transfer_decision,
                    None,
                    None,
                    cx,
                ),
                Err(error) => {
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.error = Some(error.to_string());
                    }
                    cx.notify();
                }
            }
            return;
        }
        let final_path = match browser.transfer_decision {
            TransferDecision::Rename => unique_download_path(&requested),
            TransferDecision::Overwrite | TransferDecision::Resume => Ok(requested),
        };
        let final_path = match final_path {
            Ok(path) => path,
            Err(error) => {
                self.status =
                    SharedString::from(format!("Download destination is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        if self
            .sftp_download_destinations
            .values()
            .any(|destination| destination.path == final_path)
        {
            self.status = SharedString::from(
                "Download destination is reserved by another transfer; clean up or retry it first",
            );
            if let Some(browser) = &mut self.sftp_browser {
                browser.error = Some(self.status.to_string());
            }
            cx.notify();
            return;
        }
        let directory =
            match crate::storage::staging_directory(&browser.local_path, ".muxt-transfer-") {
                Ok(directory) => Arc::new(directory),
                Err(error) => {
                    self.status =
                        SharedString::from(format!("Could not reserve download storage: {error}"));
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.error = Some(self.status.to_string());
                    }
                    cx.notify();
                    return;
                }
            };
        let partial = directory.path().join("payload");
        self.enqueue_sftp_transfer(
            SftpOperation::Download {
                remote,
                local: partial,
            },
            browser.transfer_decision,
            Some(size),
            Some(DownloadDestination {
                path: final_path,
                directory,
            }),
            cx,
        );
    }

    fn enqueue_sftp_transfer(
        &mut self,
        operation: SftpOperation,
        decision: TransferDecision,
        total: Option<u64>,
        final_download: Option<DownloadDestination>,
        cx: &mut Context<Self>,
    ) {
        let id = match self.sftp_browser.as_mut().and_then(|browser| {
            browser
                .transfers
                .enqueue_with_destination(
                    operation,
                    decision,
                    total,
                    final_download
                        .as_ref()
                        .map(|destination| destination.path.clone()),
                )
                .map_err(|error| browser.error = Some(error.to_string()))
                .ok()
        }) {
            Some(id) => id,
            None => {
                cx.notify();
                return;
            }
        };
        if let Some(path) = final_download {
            self.sftp_download_destinations.insert(id, path);
        }
        if let Some(browser) = self.sftp_browser.as_ref() {
            self.sftp_download_destinations
                .retain(|id, _| browser.transfers.get(*id).is_some());
        }
        self.pump_sftp_transfers(cx);
    }

    fn pump_sftp_transfers(&mut self, cx: &mut Context<Self>) {
        loop {
            let next = self.sftp_browser.as_ref().and_then(|browser| {
                (self
                    .sftp_cancellations
                    .len()
                    .max(browser.transfers.running_count())
                    < MAX_CONCURRENT_SFTP_TRANSFERS)
                    .then(|| browser.transfers.next_queued_id())
                    .flatten()
            });
            let Some(id) = next else {
                break;
            };
            self.launch_sftp_transfer(id, cx);
        }
    }

    fn launch_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(transfer) = browser.transfers.get(id).cloned() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.transfers.fail(
                id,
                "SSH profile changed or unavailable. Reopen the browser.",
            );
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser
                .transfers
                .fail(id, "OpenSSH `ssh` was not found on PATH");
            cx.notify();
            return;
        };
        browser.transfers.start(id, Instant::now());
        let cancelled = Arc::new(AtomicBool::new(false));
        self.sftp_cancellations.insert(id, cancelled.clone());
        let arguments = profile.native_sftp_args();
        let operation = transfer.operation.clone();
        let directory = matches!(
            operation,
            SftpOperation::UploadDirectory { .. } | SftpOperation::DownloadDirectory { .. }
        );
        let tree_progress = transfer.directory_progress.clone();
        tree_progress.planned.store(false, Ordering::Release);
        tree_progress.bytes.store(0, Ordering::Release);
        tree_progress.completed_files.store(0, Ordering::Release);
        let progress = if directory {
            tree_progress.bytes.clone()
        } else {
            Arc::new(AtomicU64::new(0))
        };
        let worker_progress = progress.clone();
        let decision = transfer.decision;
        let generation = self.sftp_browser_generation;
        let destination = self.sftp_download_destinations.get(&id).cloned();
        let timeout = Duration::from_secs(self.settings.sftp_transfer_timeout_seconds);
        let task = cx.background_executor().spawn(async move {
            let result = (|| -> anyhow::Result<String> {
                if let Some(destination) = &destination
                    && decision == TransferDecision::Resume
                    && destination.path.exists()
                {
                    let partial = destination.directory.path().join("payload");
                    if !partial.exists() {
                        let mut source = sftp::open_download_file(&destination.path)?;
                        let mut output = sftp::open_download_file(&partial)?;
                        let mut buffer = [0_u8; 32768];
                        loop {
                            anyhow::ensure!(
                                !cancelled.load(Ordering::Acquire),
                                "SFTP transfer cancelled"
                            );
                            let count = std::io::Read::read(&mut source, &mut buffer)?;
                            if count == 0 {
                                break;
                            }
                            output.write_all(&buffer[..count])?;
                        }
                    }
                }
                if directory {
                    return sftp::run_sftp_directory_with_progress(
                        &program,
                        &arguments,
                        &operation,
                        decision,
                        timeout,
                        cancelled,
                        tree_progress,
                    );
                }
                run_sftp_operation_with_progress(
                    &program,
                    &arguments,
                    &operation,
                    decision,
                    timeout,
                    cancelled,
                    Some(worker_progress),
                )
            })();
            (result, destination)
        });
        cx.spawn(async move |this, cx| {
            let (result, storage_guard) = task.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.sftp_browser_generation {
                    return;
                }
                this.finish_sftp_transfer(id, result, decision, storage_guard, cx);
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep_monitoring = this
                    .update(cx, |this, cx| {
                        if generation != this.sftp_browser_generation {
                            return false;
                        }
                        let Some(browser) = this.sftp_browser.as_mut() else {
                            return false;
                        };
                        let running = browser.transfers.get(id).is_some_and(|transfer| {
                            matches!(transfer.state, TransferState::Running)
                        });
                        if running {
                            browser
                                .transfers
                                .sync_directory_progress(id, Instant::now());
                            browser.transfers.update_progress(
                                id,
                                progress.load(Ordering::Acquire),
                                Instant::now(),
                            );
                            cx.notify();
                        }
                        running
                    })
                    .unwrap_or(false);
                if !keep_monitoring {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn finish_sftp_transfer(
        &mut self,
        id: u64,
        result: anyhow::Result<String>,
        decision: TransferDecision,
        storage_guard: Option<DownloadDestination>,
        cx: &mut Context<Self>,
    ) {
        // Release the worker's staging directory reference before refreshing the listing.
        // The destination map retains failed downloads for retry or cleanup.
        drop(storage_guard);
        self.sftp_cancellations.remove(&id);
        let final_download = self.sftp_download_destinations.get(&id).cloned();
        let cancelled = self
            .sftp_browser
            .as_ref()
            .and_then(|browser| browser.transfers.get(id))
            .is_some_and(|transfer| transfer.state == TransferState::Cancelled);
        let result = result.and_then(|_| {
            anyhow::ensure!(!cancelled, "SFTP batch cancelled");
            if let Some(destination) = final_download {
                let partial = destination.directory.path().join("payload");
                finish_download(&partial, &destination.path, decision)?;
            }
            Ok(String::new())
        });
        if let Some(browser) = self.sftp_browser.as_mut() {
            browser
                .transfers
                .sync_directory_progress(id, Instant::now());
            if cancelled {
                browser.transfers.cancel(id);
            } else {
                match result {
                    Ok(_) => {
                        browser.transfers.complete(id, Instant::now());
                        self.sftp_download_destinations.remove(&id);
                    }
                    Err(error) => {
                        browser.transfers.fail(id, error.to_string());
                    }
                }
            }
        }
        let download = self
            .sftp_browser
            .as_ref()
            .and_then(|browser| browser.transfers.get(id))
            .is_some_and(|transfer| {
                matches!(
                    transfer.operation,
                    SftpOperation::Download { .. } | SftpOperation::DownloadDirectory { .. }
                )
            });
        if download {
            self.refresh_sftp_local(cx);
        } else {
            self.refresh_sftp_browser(cx);
        }
        self.pump_sftp_transfers(cx);
    }

    fn cancel_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(cancelled) = self.sftp_cancellations.get(&id) {
            cancelled.store(true, Ordering::Release);
        }
        if let Some(browser) = self.sftp_browser.as_mut() {
            browser.transfers.cancel(id);
        }
        self.pump_sftp_transfers(cx);
        cx.notify();
    }

    fn retry_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.sftp_cancellations.contains_key(&id) {
            return;
        }
        if self
            .sftp_browser
            .as_mut()
            .is_some_and(|browser| browser.transfers.retry(id))
        {
            self.pump_sftp_transfers(cx);
        }
    }

    fn show_quick_connect(
        &mut self,
        protocol: RemoteProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_value.clear();
        let (placeholder, accessible_label) = match protocol {
            RemoteProtocol::Project => ("Project directory", "Project directory"),
            RemoteProtocol::Tmux => ("session-name", "New tmux session name"),
            RemoteProtocol::Ssh | RemoteProtocol::Sftp => ("user@host:port", "Remote destination"),
        };
        self.remote_input =
            Self::create_remote_input(String::new(), placeholder, accessible_label, cx);
        self.remote_protocol = Some(protocol);
        cx.notify();
        self.remote_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn run_task(&mut self, profile_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(label) = self
            .settings
            .task_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| profile.label.clone())
        else {
            self.status = SharedString::from(format!("Task profile not found: {profile_id}"));
            cx.notify();
            return;
        };
        let count = self.panes.len();
        self.add_terminal(&format!("task:{profile_id}"), window, cx);
        if self.panes.len() == count {
            return;
        }
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            pane.title = SharedString::from(label.clone());
        }
        self.status = SharedString::from(format!("Started task {label}"));
        self.mark_structure_changed();
        cx.notify();
    }

    fn commit_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(protocol) = self.remote_protocol else {
            return;
        };
        if protocol == RemoteProtocol::Project {
            match resolve_project_directory(&self.remote_value) {
                Ok(directory) => {
                    self.remote_protocol = None;
                    self.open_project_window(directory, Vec::new(), None, cx);
                }
                Err(error) => {
                    self.status = SharedString::from(format!("Invalid project directory: {error}"));
                    cx.notify();
                }
            }
            return;
        }
        if protocol == RemoteProtocol::Tmux {
            let name = self.remote_value.trim().to_string();
            if !valid_tmux_session_name(&name) {
                self.status = SharedString::from("Invalid tmux session name");
                cx.notify();
                return;
            }
            self.remote_protocol = None;
            self.add_terminal(&format!("tmux-new:{name}"), window, cx);
            return;
        }
        let mut profile = match quick_connect_profile(&self.remote_value) {
            Ok(profile) => profile,
            Err(error) => {
                self.status = SharedString::from(format!("Invalid remote destination: {error}"));
                cx.notify();
                return;
            }
        };
        assign_unique_profile_id(&mut profile, &self.ssh_profiles);
        let id = self
            .ssh_profiles
            .iter()
            .find(|existing| {
                existing.host == profile.host
                    && existing.user == profile.user
                    && existing.port == profile.port
                    && existing.inherit_ssh_port == profile.inherit_ssh_port
                    && existing.use_ssh_config == profile.use_ssh_config
            })
            .map_or_else(|| profile.id.clone(), |existing| existing.id.clone());
        if !self.ssh_profiles.iter().any(|existing| existing.id == id) {
            self.settings.ssh_profiles.push(profile.clone());
            self.ssh_profiles.push(profile);
            if let Ok(path) = settings_path()
                && let Err(error) = self.settings.write(&path)
            {
                self.status =
                    SharedString::from(format!("Could not save quick-connect profile: {error}"));
            }
            self.refresh_application_menus(cx);
        }
        self.remote_protocol = None;
        if protocol == RemoteProtocol::Sftp {
            self.open_sftp_browser(&id, cx);
        } else {
            self.open_remote(&id, false, cx);
            self.focus_active_terminal_next_frame(window, cx);
        }
    }

    fn open_ssh_config(&mut self, cx: &mut Context<Self>) {
        let Some(home) = platform_home_directory() else {
            self.status = SharedString::from("SSH config is unavailable: home directory not found");
            cx.notify();
            return;
        };
        let directory = home.join(".ssh");
        let path = directory.join("config");
        let result = fs::create_dir_all(&directory).and_then(|_| {
            let mut options = OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            options.open(&path).map(|_| ())
        });
        if let Err(error) = result {
            self.status = SharedString::from(format!("Could not open SSH config: {error}"));
        } else if let Some(url) = validated_file_url(&path.to_string_lossy(), None) {
            cx.open_url(&url);
            self.status = SharedString::from("Opened SSH config");
        }
        cx.notify();
    }

    fn invalidate_search_for_changed_pane(&mut self, cx: &mut Context<Self>) {
        if self.search_open && self.search_pane_id != self.active_pane_id {
            let query = self.search_query.clone();
            self.update_search_query(&query, cx);
        }
    }

    fn refresh_output(&mut self, cx: &mut Context<Self>) {
        self.invalidate_search_for_changed_pane(cx);
        self.poll_local_files(cx);
        let refresh_started = Instant::now();
        let mut changed = self.autosave_if_due() | self.reload_settings_if_changed(cx);
        let mut terminal_changed = false;
        let mut metadata_changed = false;
        let mut diagnostic_events = Vec::new();
        let notification_profiles = self
            .ssh_profiles
            .iter()
            .filter(|profile| profile.notifications)
            .map(|profile| profile.id.clone())
            .collect::<HashSet<_>>();
        if self.status != self.timed_status {
            self.timed_status = self.status.clone();
            self.status_deadline = if self.status.is_empty() || status_is_actionable(&self.status) {
                None
            } else {
                Some(Instant::now() + STATUS_TOAST_DURATION)
            };
        } else if self
            .status_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.status = SharedString::default();
            self.timed_status = SharedString::default();
            self.status_deadline = None;
            changed = true;
        }
        if self
            .search_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.search_deadline = None;
            self.refresh_search_matches_incrementally(cx);
            self.reveal_current_search_match(cx);
            changed = true;
        }
        for pane in &mut self.panes {
            if pane
                .visual_attention_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                pane.visual_attention_deadline = None;
                changed = true;
            }
            if pane.session.is_none()
                && pane
                    .reconnect_deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
            {
                pane.reconnect_deadline = None;
                pane.reconnect_attempts = pane.reconnect_attempts.saturating_add(1);
                drop(pane.model.borrow_mut().take_response_bytes());
                match spawn_shell(
                    pane.shell.as_ref(),
                    pane.model.borrow().columns(),
                    pane.model.borrow().rows(),
                    pane.working_directory.as_ref(),
                    PaneServices {
                        shell_profiles: &self.shell_profiles,
                        ssh_profiles: &self.ssh_profiles,
                        task_profiles: &self.settings.task_profiles,
                        shell_arguments: &self.settings.shell_arguments,
                        shell_environment: &self.settings.shell_environment,
                        login_shell: self.settings.login_shell,
                        output_events: &self.output_events,
                        scrollback_lines: self.settings.scrollback_lines,
                        ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
                    },
                ) {
                    Ok(session) => {
                        pane.session = Some(session);
                        pane.status = TerminalTabStatus::running();
                        pane.lifecycle = PaneLifecycle::Reconnecting;
                        pane.model.borrow_mut().write(&format!(
                            "\r\nreconnect attempt {} started\r\n",
                            pane.reconnect_attempts
                        ));
                    }
                    Err(error) => {
                        pane.lifecycle = PaneLifecycle::Failed(error.to_string().into());
                        pane.status = TerminalTabStatus::exited(-1);
                    }
                }
                changed = true;
                terminal_changed = true;
            }
            if let Some(mut session) = pane.session.take() {
                // Sample completion before draining so output queued before EOF
                // cannot be mistaken for an already empty output stream.
                let reader_status = session.reader_status().clone();
                let output = session.drain_output();
                if !output.is_empty() {
                    let output_text = String::from_utf8_lossy(&output);
                    pane.model.borrow_mut().write_bytes(&output);
                    let remote_lifecycle = (pane.shell.starts_with("ssh:")
                        || pane.shell.starts_with("sftp:"))
                    .then(|| classify_remote_output(&output_text))
                    .flatten();
                    let bell_sequence = pane.model.borrow().bell_sequence();
                    if bell_sequence != pane.last_bell_sequence {
                        pane.last_bell_sequence = bell_sequence;
                        if self.settings.bell_behavior == BellBehavior::Visual {
                            pane.visual_attention_deadline =
                                Some(Instant::now() + Duration::from_millis(600));
                        }
                    }
                    if let Some((sequence, notification)) =
                        pane.model.borrow().latest_notification()
                        && sequence != pane.last_notification_sequence
                    {
                        pane.last_notification_sequence = sequence;
                        let profile_notifications = pane
                            .shell
                            .strip_prefix("ssh:")
                            .or_else(|| pane.shell.strip_prefix("sftp:"))
                            .is_some_and(|id| notification_profiles.contains(id));
                        if pane.id != self.active_pane_id
                            && (self.settings.terminal_notifications || profile_notifications)
                        {
                            let body = notification.body.chars().take(256).collect::<String>();
                            let source = if notification.title.is_empty() {
                                pane.title.to_string()
                            } else {
                                notification.title.to_string()
                            };
                            self.status = SharedString::from(format!("{source}: {body}"));
                            pane.visual_attention_deadline =
                                Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                    if !pane.custom_title {
                        let model = pane.model.borrow();
                        let title = if !model.title().trim().is_empty() {
                            Some(reported_terminal_title(model.title(), &self.shell_profiles))
                        } else if let Some(label) =
                            windows_shell_label(&pane.shell, &self.shell_profiles)
                        {
                            Some(label)
                        } else {
                            model.current_directory().and_then(|directory| {
                                Path::new(directory.as_ref())
                                    .file_name()
                                    .filter(|name| !name.is_empty())
                                    .map(|name| {
                                        SharedString::from(name.to_string_lossy().into_owned())
                                    })
                            })
                        };
                        if let Some(title) = title
                            && !title.trim().is_empty()
                            && title != pane.title
                        {
                            pane.title = title;
                            metadata_changed = true;
                        }
                    }
                    if !pane.shell.starts_with("ssh:") && !pane.shell.starts_with("sftp:") {
                        let reported_directory = pane
                            .model
                            .borrow()
                            .current_directory()
                            .map(|directory| PathBuf::from(directory.as_ref()));
                        if reported_directory.is_some()
                            && reported_directory != pane.working_directory
                        {
                            pane.working_directory = reported_directory;
                            metadata_changed = true;
                        }
                    }
                    pane.status.busy = false;
                    if let Some((lifecycle, message)) = remote_lifecycle {
                        pane.lifecycle = lifecycle;
                        self.status = SharedString::from(message.clone());
                        diagnostic_events.push((DiagnosticLevel::Warning, message));
                    } else if matches!(
                        pane.lifecycle,
                        PaneLifecycle::Starting
                            | PaneLifecycle::Running
                            | PaneLifecycle::Reconnecting
                    ) {
                        pane.lifecycle = PaneLifecycle::Idle;
                    }
                    if pane.id != self.active_pane_id {
                        pane.status.dirty = true;
                    }
                    changed = true;
                    terminal_changed = true;
                }
                // Also retry on the periodic refresh when the child is waiting for a reply.
                if let Err(error) = pane.model.borrow_mut().flush_responses(&mut session)
                    && error.kind() != std::io::ErrorKind::WouldBlock
                {
                    self.status = format!("PTY response failed: {error}").into();
                    changed = true;
                }
                let exit_code = session.try_exit_code();
                if exit_code.is_some()
                    && (cfg!(unix) && matches!(reader_status, TerminalReaderStatus::Running)
                        || !output.is_empty())
                {
                    // The process waiter and output reader finish independently.
                    // Keep draining across refreshes, including bounded batches.
                    // Only Unix can wait for EOF here: ConPTY may keep its output
                    // pipe open until the session drops its pseudoconsole handle.
                    pane.reader_closed_deadline = None;
                    pane.session = Some(session);
                } else if let Some(code) = exit_code {
                    pane.reader_closed_deadline = None;
                    pane.status.lifecycle =
                        TerminalProcessStatus::Exited(TerminalExitStatus { code });
                    pane.status.busy = false;
                    pane.lifecycle = PaneLifecycle::Exited(code);
                    if let Some(delay) = reconnect_delay_for(
                        pane.shell.as_ref(),
                        code,
                        pane.reconnect_attempts,
                        &self.ssh_profiles,
                    ) {
                        pane.reconnect_deadline = Some(Instant::now() + delay);
                        pane.lifecycle = PaneLifecycle::Reconnecting;
                    }
                    if pane.id != self.active_pane_id {
                        pane.status.dirty = true;
                    }
                    pane.model
                        .borrow_mut()
                        .write(&format!("\r\nprocess exited with status {code}\r\n"));
                    self.status = SharedString::from(if pane.reconnect_deadline.is_some() {
                        format!(
                            "Connection exited in {}; reconnect attempt {} is scheduled",
                            pane.title,
                            pane.reconnect_attempts.saturating_add(1)
                        )
                    } else {
                        format!("Process exited in {} with status {code}", pane.title)
                    });
                    diagnostic_events.push((
                        if code == 0 {
                            DiagnosticLevel::Info
                        } else {
                            DiagnosticLevel::Warning
                        },
                        format!("Process exited with status {code}"),
                    ));
                    changed = true;
                    terminal_changed = true;
                } else {
                    match reader_status {
                        TerminalReaderStatus::Running => {
                            pane.reader_closed_deadline = None;
                            pane.session = Some(session);
                        }
                        TerminalReaderStatus::Closed => {
                            let deadline = pane
                                .reader_closed_deadline
                                .get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
                            if Instant::now() < *deadline {
                                pane.session = Some(session);
                            } else {
                                let _ = session.terminate();
                                pane.status = TerminalTabStatus::exited(-1);
                                pane.lifecycle = PaneLifecycle::Failed(SharedString::from(
                                    "PTY output stream closed before the process exited",
                                ));
                                self.status = SharedString::from(format!(
                                    "PTY output failed in {}: stream closed unexpectedly",
                                    pane.title
                                ));
                                diagnostic_events.push((
                                    DiagnosticLevel::Error,
                                    "PTY output failed: stream closed unexpectedly".into(),
                                ));
                                changed = true;
                            }
                        }
                        TerminalReaderStatus::Failed(error) => {
                            let _ = session.terminate();
                            pane.reader_closed_deadline = None;
                            pane.status = TerminalTabStatus::exited(-1);
                            pane.lifecycle =
                                PaneLifecycle::Failed(SharedString::from(error.clone()));
                            pane.model
                                .borrow_mut()
                                .write(&format!("\r\nPTY output reader failed: {error}\r\n"));
                            self.status = SharedString::from(format!(
                                "PTY output failed in {}: {error}",
                                pane.title
                            ));
                            diagnostic_events.push((
                                DiagnosticLevel::Error,
                                format!("PTY output failed: {error}"),
                            ));
                            changed = true;
                            terminal_changed = true;
                        }
                    }
                }
            }
        }
        for (level, message) in diagnostic_events {
            self.log_diagnostic(level, "terminal", &message);
        }
        let has_blinking_content = !self.settings.reduced_motion
            && self.focused_pane_id.as_ref().is_some_and(|focused| {
                self.panes
                    .iter()
                    .find(|pane| pane.id == *focused)
                    .is_some_and(|pane| pane.model.borrow().has_blinking_content())
            });
        if has_blinking_content && self.last_blink.elapsed() >= Duration::from_millis(500) {
            self.blink_visible = !self.blink_visible;
            self.last_blink = Instant::now();
            changed = true;
        } else if !has_blinking_content {
            self.blink_visible = true;
        }
        if terminal_changed
            && self.search_open
            && !self.search_query.is_empty()
            && self.search_deadline.is_none()
        {
            self.search_deadline = Some(Instant::now() + Duration::from_millis(150));
        }
        if metadata_changed {
            self.mark_structure_changed();
            changed = true;
        }
        if changed {
            cx.notify();
        }
        if self.settings.performance_tracing_enabled {
            let elapsed = refresh_started.elapsed();
            if elapsed >= Duration::from_millis(8) {
                self.log_diagnostic(
                    DiagnosticLevel::Debug,
                    "performance",
                    &format!(
                        "workspace refresh took {} microseconds",
                        elapsed.as_micros()
                    ),
                );
            }
        }
    }

    fn write_input(&mut self, input: &PaneInput, cx: &mut Context<Self>) {
        if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == input.pane_id)
            && let Some(session) = &mut pane.session
        {
            if !pane.status.is_running() {
                return;
            }
            pane.model.borrow_mut().scroll_to_bottom();
            pane.status.busy = true;
            pane.lifecycle = PaneLifecycle::Busy;
            if let Err(error) = session.write(&input.bytes) {
                self.status = SharedString::from(format!("PTY write failed: {error}"));
                pane.status.busy = false;
                pane.lifecycle = PaneLifecycle::Failed(SharedString::from(error.to_string()));
            }
            // Only refresh_output drains bytes so input cannot bypass bell,
            // title, working-directory or remote lifecycle processing.
            cx.notify();
        }
    }

    fn update_selection(&mut self, payload: &PaneSelection, cx: &mut Context<Self>) {
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == payload.pane_id)
        {
            pane.model.borrow_mut().set_selection(payload.selection);
            if self.settings.copy_on_select {
                let _ = pane.model.borrow().copy_selection_to_clipboard(cx);
            }
            cx.notify();
        }
    }

    fn scroll_viewport(&mut self, payload: &PaneScroll, cx: &mut Context<Self>) {
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == payload.pane_id)
        {
            if payload.delta > 0 {
                pane.model
                    .borrow_mut()
                    .scroll_up(payload.delta.unsigned_abs());
            } else {
                pane.model
                    .borrow_mut()
                    .scroll_down(payload.delta.unsigned_abs());
            }
            cx.notify();
        }
    }

    fn resize_pane(&mut self, payload: &PaneResize, cx: &mut Context<Self>) {
        let mut resized = false;
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == payload.pane_id)
        {
            let columns = payload.size.columns.max(1);
            let rows = payload.size.rows.max(1);
            if pane.model.borrow().columns() == columns && pane.model.borrow().rows() == rows {
                return;
            }
            pane.model.borrow_mut().resize(columns, rows);
            resized = true;
            if let Some(session) = &mut pane.session
                && let Err(error) = session.resize(columns, rows)
            {
                self.status = SharedString::from(format!("PTY resize failed: {error}"));
            }
            cx.notify();
        }
        if resized {
            if self.search_open
                && self.active_pane_id == payload.pane_id
                && !self.search_query.is_empty()
                && !self.search_pending
            {
                self.search_matches.clear();
                self.search_deadline = Some(Instant::now() + Duration::from_millis(150));
            }
            self.mark_structure_changed();
        }
    }

    fn handle_terminal_focus(
        &mut self,
        pane_id: &SharedString,
        focused: bool,
        cx: &mut Context<Self>,
    ) {
        let mut write_error = None;
        if let Some(pane) = self.panes.iter_mut().find(|pane| pane.id == *pane_id) {
            let modes = pane.model.borrow().modes();
            if let Some(bytes) = terminal_focus_event_bytes(focused, modes)
                && let Some(session) = &mut pane.session
                && let Err(error) = session.write(&bytes)
            {
                write_error = Some(error);
            }
            if focused {
                pane.status.dirty = false;
            }
        }
        if let Some(error) = write_error {
            self.status = SharedString::from(format!("PTY focus report failed: {error}"));
        }
        if focused
            && self.active_pane_id != *pane_id
            && let Some(stack_id) = find_tab_stack(self.layout.root(), pane_id)
        {
            let _ = self.layout.select_tab(&stack_id, pane_id);
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id.clone();
            self.mark_structure_changed();
        }
        if focused {
            self.focused_pane_id = Some(pane_id.clone());
        } else if self.focused_pane_id.as_ref() == Some(pane_id) {
            self.focused_pane_id = None;
            self.blink_visible = true;
        }
        cx.notify();
    }

    fn ensure_focus_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live_ids = self
            .panes
            .iter()
            .map(|pane| pane.id.clone())
            .collect::<HashSet<_>>();
        self.focus_subscriptions
            .retain(|pane_id, _| live_ids.contains(pane_id));
        let unregistered = self
            .panes
            .iter()
            .filter(|pane| !self.focus_subscriptions.contains_key(&pane.id))
            .map(|pane| (pane.id.clone(), pane.focus.clone()))
            .collect::<Vec<_>>();
        for (pane_id, focus) in unregistered {
            let focus_in_id = pane_id.clone();
            let focus_in = cx.on_focus_in(&focus, window, move |this, _, cx| {
                this.handle_terminal_focus(&focus_in_id, true, cx);
            });
            let focus_out_id = pane_id.clone();
            let focus_out = cx.on_focus_out(&focus, window, move |this, _, _, cx| {
                this.handle_terminal_focus(&focus_out_id, false, cx);
            });
            self.focus_subscriptions
                .insert(pane_id, vec![focus_in, focus_out]);
        }
    }
}

impl Drop for TerminalWorkspace {
    fn drop(&mut self) {
        self.search_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel.store(true, Ordering::Release);
        if self.workspace_lock.is_some()
            && let Err(error) = write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())
        {
            self.log_diagnostic(
                DiagnosticLevel::Error,
                "workspace.shutdown",
                &error.to_string(),
            );
        }
        for cancellation in self.sftp_cancellations.values() {
            cancellation.store(true, Ordering::Release);
        }
    }
}

impl Render for TerminalWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_focus_subscriptions(window, cx);
        let availability = self.command_availability();
        if availability != self.menu_availability {
            self.menu_availability = availability;
            self.refresh_application_menus(cx);
        }
        let theme = guic::tokens::Theme::global(cx).clone();
        let panes = self.render_states();
        let input_router = Rc::new(cx.listener(|this, input: &PaneInput, _, cx| {
            this.write_input(input, cx);
        }));
        let selection_router = Rc::new(cx.listener(|this, payload: &PaneSelection, _, cx| {
            this.update_selection(payload, cx);
        }));
        let scroll_router = Rc::new(cx.listener(|this, payload: &PaneScroll, _, cx| {
            this.scroll_viewport(payload, cx);
        }));
        let resize_router = Rc::new(cx.listener(|this, payload: &PaneResize, _, cx| {
            this.resize_pane(payload, cx);
        }));
        let link_router = Rc::new(cx.listener(|this, payload: &PaneLink, _, cx| {
            this.activate_osc_link(payload, cx);
        }));
        let link_hover_router = Rc::new(cx.listener(|this, payload: &PaneLinkHover, _, cx| {
            this.update_hovered_link(payload, cx);
        }));
        let pane_routers = PaneEventRouters {
            input: input_router,
            selection: selection_router,
            scroll: scroll_router,
            resize: resize_router,
            link: link_router,
            link_hover: link_hover_router,
        };
        let dock_command_router: DockCommandRouter =
            Rc::new(cx.listener(|this, command: &DockCommand, window, cx| {
                this.apply_dock_command(command, window, cx);
            }));
        let split_resize_router: SplitResizeRouter =
            Rc::new(cx.listener(|this, resize: &SplitResize, _, cx| {
                let command = DockCommand::ResizeSplit(
                    DockSplitResize::new(resize.stack_id.clone(), resize.axis, resize.ratio)
                        .split_id(resize.split_id.clone()),
                );
                if this.layout.apply(&command) {
                    this.status = SharedString::from("Resized terminal panes");
                    this.mark_structure_changed();
                    cx.notify();
                }
            }));
        let context_menu_router: ContextMenuRouter = Rc::new(cx.listener(
            |this, event: &WorkspaceContextMenuEvent, window, cx| {
                this.handle_context_menu_event(event, window, cx);
            },
        ));
        let palette_open = self.palette_open;
        let command_palette = self.command_palette.clone();
        let terminal_font_size = self.terminal_font_size;
        let blink_visible = self.settings.reduced_motion || self.blink_visible;
        let navigator = if self.navigator_visible {
            self.render_sidebar(window, cx)
        } else {
            div().into_any_element()
        };
        let workspace_context_menu = self.context_menu.as_ref().and_then(|state| {
            let menu = match &state.target {
                WorkspaceContextTarget::Terminal(id) => {
                    terminal_context_menu(panes.iter().find(|pane| pane.id == *id)?)
                }
                WorkspaceContextTarget::Tab(selection) => {
                    let tabs = find_stack(self.layout.root(), selection.stack_id())?;
                    tab_context_menu(tabs, selection.tab_id(), panes.len())?
                }
            };
            Some(render_workspace_context_menu(
                state.anchor,
                menu,
                context_menu_router.clone(),
                self.context_menu_focus.clone(),
            ))
        });
        let workspace_body = if self.pane_zoomed {
            render_terminal_body(
                &self.active_pane_id,
                &panes,
                pane_routers.clone(),
                terminal_font_size,
                blink_visible,
                context_menu_router,
            )
        } else {
            render_compact_dock_node(
                self.layout.root(),
                self.workspace_drag_id,
                window.window_handle().window_id(),
                &panes,
                pane_routers,
                dock_command_router,
                split_resize_router,
                terminal_font_size,
                blink_visible,
                &self.active_pane_id,
                context_menu_router,
                &theme,
            )
        };

        let mut root = div()
            .id("muxt-workspace")
            .text_size(px(theme.typography.text_sm))
            .key_context(if availability.has_selection {
                "MuxtWorkspace TerminalSelection"
            } else {
                "MuxtWorkspace"
            })
            .on_action(cx.listener(|this, action: &InvokeCommand, window, cx| {
                this.execute_command(&action.command, window, cx);
            }))
            .on_action(cx.listener(|this, action: &SearchQueryChanged, _, cx| {
                this.update_search_query(&action.query, cx);
            }))
            .on_action(cx.listener(|this, action: &RenameQueryChanged, _, cx| {
                this.rename_value = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &RemoteQueryChanged, _, cx| {
                this.remote_value = action.query.chars().take(512).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SettingsQueryChanged, _, cx| {
                this.settings_query = action.query.chars().take(128).collect();
                this.settings_view.reset_results();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &WorkspaceNameChanged, _, cx| {
                this.workspace_name_value = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SftpQueryChanged, _, cx| {
                this.sftp_value = action.query.chars().take(255).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &NavigatorQueryChanged, _, cx| {
                this.navigator_query = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &ApplySetting, window, cx| {
                this.apply_setting(&action.operation, &action.target, window, cx);
            }))
            .on_action(cx.listener(|this, action: &DropWorkspaceTab, window, cx| {
                let command = DockCommand::DropTab {
                    payload: action.payload.dock.clone(),
                    target: action.target.clone(),
                };
                if action.payload.source_workspace == this.workspace_drag_id {
                    this.apply_dock_command(&command, window, cx);
                } else if this.accept_cross_window_tab(
                    Some(action.payload.source_workspace),
                    &action.payload.dock,
                    &action.target,
                    cx,
                ) {
                    this.sync_active_dock_selection();
                    this.status = SharedString::from("Moved terminal from another window");
                    this.mark_structure_changed();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &DismissPalette, window, cx| {
                this.dismiss_palette(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.dismiss_topmost_transient(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .bg(theme.background())
            .flex()
            .flex_col()
            .when(cfg!(target_os = "windows"), |root| {
                #[cfg(target_os = "windows")]
                let root = root.child(self.render_application_menubar(window, cx));
                root
            })
            .child(self.render_header(window, cx))
            .child(
                div().flex().flex_1().min_h_0().child(navigator).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .debug_selector(|| "workspace-terminal-area".to_string())
                                .flex_1()
                                .min_h_0()
                                .child(workspace_body),
                        )
                        .child(self.render_status(cx)),
                ),
            );
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .child(self.render_info_dialog(window, cx))
                .child(self.render_prompt(window, cx))
                .child(self.render_confirmation(cx)),
        );
        if let Some(menu) = workspace_context_menu {
            root = root.child(menu);
        }
        if palette_open {
            // The scrim owns outside presses; the card shields it from inside
            // presses. Neither can fall through to terminal mouse reporting.
            root = root.child(guic::core::overlay_portal(
                div().absolute().inset_0().child(guic::core::FocusTrap::new(
                    "workspace-command-palette-focus",
                    div()
                        .size_full()
                        .flex()
                        .justify_center()
                        .items_start()
                        .pt((window.viewport_size().height * 0.15).min(px(96.)))
                        .px_6()
                        .child(
                            div()
                                .id("workspace-command-palette-scrim")
                                .debug_selector(|| "workspace-command-palette-scrim".into())
                                .absolute()
                                .inset_0()
                                .occlude()
                                .bg(theme.background().opacity(0.82))
                                .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                                    this.dismiss_palette(window, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(theme.typography.text_sm))
                                .line_height(gpui::relative(1.25))
                                .id("workspace-command-palette-card")
                                .debug_selector(|| "workspace-command-palette-card".into())
                                .w_full()
                                .max_w(px(640.0))
                                .occlude()
                                .child(command_palette),
                        ),
                )),
                guic::core::OverlayPriority::MODAL,
            ));
        }
        root
    }
}

fn toolbar_popover(
    trigger: impl IntoElement,
    content: Option<AnyElement>,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    align_right: bool,
) -> impl IntoElement {
    let mut container = div().relative().flex_shrink_0().child(trigger).child(
        canvas(
            move |bounds, _, _| trigger_bounds.set(Some(bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    if let Some(content) = content {
        let position = div().absolute().top(relative(1.0));
        let (position, anchor) = if align_right {
            (position.right_0(), gpui::Anchor::TopRight)
        } else {
            (position.left_0(), gpui::Anchor::TopLeft)
        };
        container = container.child(
            position.child(guic::core::overlay_portal(
                gpui::anchored()
                    .anchor(anchor)
                    .offset(gpui::point(px(0.0), px(4.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(content),
                guic::core::OverlayPriority::FLOATING,
            )),
        );
    }
    container
}

#[cfg(windows)]
fn windows_caption_drag(title: Option<String>) -> impl IntoElement {
    div()
        .id("windows-caption-drag")
        .debug_selector(|| "windows-caption-drag".into())
        .flex_1()
        .min_w_0()
        .h_full()
        .window_control_area(gpui::WindowControlArea::Drag)
        .when_some(title, |drag, title| {
            drag.child(
                canvas(
                    move |bounds, window, cx| {
                        // Keep equal space on both sides of the window center, even
                        // when the menus are wider than the caption buttons.
                        let center = window.viewport_size().width / 2.0;
                        let half = (center - bounds.left()).min(bounds.right() - center) - px(8.0);
                        if half < px(24.0) {
                            return None;
                        }
                        let mut label = div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .child(
                                div()
                                    .debug_selector(|| "windows-caption-title".into())
                                    .truncate()
                                    .child(title),
                            )
                            .into_any_element();
                        label.prepaint_as_root(
                            gpui::point(center - half, bounds.top()),
                            size(half * 2.0, bounds.size.height).into(),
                            window,
                            cx,
                        );
                        Some(label)
                    },
                    |_, label, window, cx| {
                        if let Some(mut label) = label {
                            label.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
        })
}

impl TerminalWorkspace {
    fn render_toolbar_menu(
        &self,
        compact_menubar: bool,
        trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(menu_kind) = self.toolbar_menu else {
            return div().into_any_element();
        };
        #[cfg(not(windows))]
        let _ = compact_menubar;
        let items = match menu_kind {
            #[cfg(windows)]
            ToolbarMenuKind::ApplicationList => application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .into_iter()
            .enumerate()
            .map(|(index, menu)| {
                GuicMenuItem::new(format!("bar:{index}"), format!("{} ›", menu.name))
            })
            .collect(),
            #[cfg(target_os = "windows")]
            ToolbarMenuKind::Application(index) => application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .get(index)
            .map(|menu| {
                if let Some(AppMenuItem::Submenu(submenu)) = self
                    .application_submenu
                    .and_then(|index| menu.items.get(index))
                {
                    let mut items = vec![GuicMenuItem::new("menu:back", "‹ Back")];
                    items.extend(in_window_menu_items(&submenu.items));
                    items
                } else {
                    let mut items = in_window_menu_items(&menu.items);
                    if compact_menubar {
                        items.insert(0, GuicMenuItem::new("bar:back", "‹ All Menus"));
                    }
                    items
                }
            })
            .unwrap_or_default(),
            ToolbarMenuKind::NewTerminal => {
                let mut items = vec![GuicMenuItem::new(
                    WorkspaceCommand::NewTerminal.id(),
                    "Default Profile",
                )];
                for profile in &self.shell_profiles {
                    if !profile.is_default() {
                        items.push(
                            GuicMenuItem::new(
                                format!("shell:{}", profile.id()),
                                profile.label().clone(),
                            )
                            .disabled(!profile.is_available()),
                        );
                    }
                }
                items
            }
            ToolbarMenuKind::Split => vec![
                GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
                GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::BalancePanes.id(), "Balance Panes"),
            ],
            ToolbarMenuKind::More => vec![
                GuicMenuItem::new(WorkspaceCommand::ShowPalette.id(), "Command Palette…"),
                GuicMenuItem::new(
                    WorkspaceCommand::ToggleNavigator.id(),
                    if self.navigator_visible {
                        "Hide Navigator"
                    } else {
                        "Show Navigator"
                    },
                ),
                GuicMenuItem::new(WorkspaceCommand::OpenLocalFiles.id(), "File Explorer…"),
                GuicMenuItem::new(WorkspaceCommand::QuickConnectSsh.id(), "Quick Connect SSH…"),
                GuicMenuItem::new(
                    WorkspaceCommand::QuickConnectSftp.id(),
                    "Quick Connect SFTP…",
                ),
                GuicMenuItem::new(WorkspaceCommand::ShowSettings.id(), "Settings…"),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
                GuicMenuItem::new(WorkspaceCommand::RenameTab.id(), "Rename Tab…"),
                GuicMenuItem::new(WorkspaceCommand::TogglePinTab.id(), "Pin or Unpin Tab"),
                GuicMenuItem::new(
                    WorkspaceCommand::TogglePaneZoom.id(),
                    if self.pane_zoomed {
                        "Restore Pane Layout"
                    } else {
                        "Zoom Active Pane"
                    },
                ),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::RestartTerminal.id(), "Restart Terminal"),
                GuicMenuItem::new(
                    WorkspaceCommand::TerminateTerminal.id(),
                    "Terminate Process",
                )
                .danger(true),
                GuicMenuItem::new(
                    WorkspaceCommand::ForceCloseTerminal.id(),
                    "Force Close Process",
                )
                .danger(true),
            ],
        };
        let workspace = cx.entity();
        let close_workspace = workspace.clone();
        let availability = self.command_availability();
        let items = items
            .into_iter()
            .map(|item| {
                let Some(command) = WorkspaceCommand::from_id(item.id()) else {
                    return item;
                };
                let disabled =
                    !item.is_activatable() || !command_is_available(command, availability);
                let mut item = item.disabled(disabled);
                if let Some(keys) = self.settings.display_binding_for(command) {
                    item = item.shortcut(keys);
                }
                item
            })
            .collect();
        let menu = GuicMenu::new(format!("toolbar-{menu_kind:?}-menu"))
            .items(items)
            .min_width(190.0)
            .focusable(self.toolbar_menu_focus.clone())
            .active_index(self.toolbar_menu_active)
            .on_highlight(cx.listener(|this, index: &usize, _, cx| {
                this.toolbar_menu_active = Some(*index);
                cx.notify();
            }))
            .on_activate(cx.listener(|this, command_id: &SharedString, window, cx| {
                #[cfg(target_os = "windows")]
                if let Some(index) = command_id.strip_prefix("bar:") {
                    this.toolbar_menu = Some(index.parse().map_or(
                        ToolbarMenuKind::ApplicationList,
                        ToolbarMenuKind::Application,
                    ));
                    this.application_submenu = None;
                    this.toolbar_menu_active = None;
                    cx.notify();
                    return;
                }
                #[cfg(windows)]
                if let Some(index) = command_id.strip_prefix("menu:") {
                    this.application_submenu = index.parse().ok();
                    this.toolbar_menu_active = None;
                    cx.notify();
                    return;
                }
                let _ = this;
                window.dispatch_action(
                    Box::new(InvokeCommand {
                        command: command_id.to_string(),
                    }),
                    cx,
                );
            }))
            .on_close(move |window, cx| {
                close_workspace.update(cx, |this, cx| {
                    this.close_toolbar_menu(window, cx);
                });
            });
        div()
            .id("toolbar-menu-surface")
            .debug_selector(|| "toolbar-menu-surface".into())
            .occlude()
            .on_mouse_down_out(move |event, window, cx| {
                if trigger_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                workspace.update(cx, |this, cx| this.close_toolbar_menu(window, cx));
            })
            .child(ScrollableMenu(menu))
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.status.is_empty() {
            return div().into_any_element();
        }
        let theme = guic::tokens::Theme::global(cx);
        if status_is_actionable(&self.status) {
            div()
                .id("workspace-error-status")
                .accessibility(AccessibilityProps::new(Role::Alert).label(self.status.clone()))
                .w_full()
                .px_2()
                .py_1()
                .border_t_1()
                .border_color(theme.border())
                .bg(theme.background())
                .flex()
                .items_center()
                .gap_2()
                .child(
                    guic::icons::Icon::new(guic::icons::IconName::AlertTriangle)
                        .size(15.)
                        .color(theme.warning())
                        .decorative(true),
                )
                .child(
                    div()
                        .id("status-message")
                        .min_w_0()
                        .flex_1()
                        .max_h(px(72.))
                        .overflow_y_scroll()
                        .child(Label::new(self.status.clone())),
                )
                .child(
                    Button::new("×")
                        .id("status-dismiss")
                        .accessible_label("Dismiss message")
                        .ghost()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.status = SharedString::default();
                            this.focus_active_terminal_next_frame(window, cx);
                            cx.notify();
                        }))
                        .tooltip("Dismiss message"),
                )
                .into_any_element()
        } else {
            div()
                .id("workspace-toast-status")
                .accessibility(AccessibilityProps::new(Role::Status).label(self.status.clone()))
                .absolute()
                .right(px(12.0))
                .bottom(px(12.0))
                .max_w(px(420.0))
                .max_h(px(96.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .rounded(px(theme.radius.md))
                .border_1()
                .border_color(theme.border())
                .bg(theme.background().opacity(0.96))
                .child(Label::new(self.status.clone()))
                .into_any_element()
        }
    }

    fn render_search(
        &self,
        window: &Window,
        trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let pending = self.search_pending || self.search_deadline.is_some();
        let result = if self.search_query.is_empty() {
            "Enter a search term".to_string()
        } else if pending {
            "Searching…".to_string()
        } else if let Some(error) = &self.search_error {
            // Regex diagnostics can include the entire query and a multi-line caret diagram.
            format!(
                "Invalid pattern · {}",
                error
                    .lines()
                    .last()
                    .unwrap_or_default()
                    .trim_start_matches("error: ")
            )
        } else if self.search_matches.is_empty() {
            "No matches".to_string()
        } else {
            format!("{} / {}", self.search_index + 1, self.search_matches.len())
        };
        let can_navigate = pending || !self.search_matches.is_empty();
        let navigation = |id, glyph, label, hint, direction| {
            Button::new(glyph)
                .id(id)
                .accessible_label(label)
                .ghost()
                .size(ComponentSize::Small)
                .disabled(!can_navigate)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.move_search(direction, cx);
                    this.show_search(window, cx);
                }))
                .tooltip(hint)
                .id(format!("{id}-hint"))
        };
        let mut filters = div().flex().flex_wrap().items_center().gap_1();
        let options = self.search_options;
        for (command, text, label, enabled) in [
            (
                WorkspaceCommand::ToggleSearchCaseSensitive,
                "Aa",
                "Match case",
                options.case_sensitive,
            ),
            (
                WorkspaceCommand::ToggleSearchWholeWord,
                "Word",
                "Match whole words",
                options.whole_word,
            ),
            (
                WorkspaceCommand::ToggleSearchRegex,
                ".*",
                "Use regular expressions",
                options.regex,
            ),
            (
                WorkspaceCommand::ToggleSearchSelectionOnly,
                "Selection",
                "Search selected text only",
                options.selection_only,
            ),
            (
                WorkspaceCommand::ToggleSearchCommandOutput,
                "Output",
                "Search command output only",
                options.command_output_only,
            ),
        ] {
            let button = Button::new(text)
                .id(command.id())
                .size(ComponentSize::Small);
            let button = if enabled {
                button.primary()
            } else {
                button.ghost()
            };
            filters = filters.child(
                button
                    .accessible_label(format!("{label}, {}", on_off(enabled)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute_command(command.id(), window, cx);
                        this.show_search(window, cx);
                    }))
                    .tooltip(label)
                    .id(format!("{}-hint", command.id())),
            );
        }
        let count = div()
            .id("terminal-search-result-count")
            .debug_selector(|| "terminal-search-result-count".into())
            .accessibility(AccessibilityProps::new(Role::Status).label(result.clone()))
            .flex_1()
            .min_w(px(110.0))
            .when(self.search_error.is_some() && !pending, |count| {
                count.flex_basis(relative(1.0))
            })
            .truncate()
            .text_right()
            .text_color(if self.search_error.is_some() && !pending {
                theme.danger()
            } else {
                theme.muted_foreground()
            })
            .child(result);
        div()
            .text_size(px(theme.typography.text_sm))
            .id("terminal-search-surface")
            .occlude()
            .on_mouse_down_out(cx.listener(
                move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if trigger
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return;
                    }
                    this.search_open = false;
                    // Restore focus during capture so the clicked control can take it next.
                    this.focus_active_terminal_if_unobstructed(window, cx);
                    cx.notify();
                },
            ))
            .debug_selector(|| "terminal-search-surface".to_string())
            .w((window.viewport_size().width - px(16.0)).min(px(520.0)))
            .p_2()
            .rounded(px(theme.radius.md))
            .border_1()
            .border_color(theme.border())
            .bg(theme.background())
            .shadow_md()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                let key = &event.keystroke;
                                if key.key == "enter"
                                    && (key.modifiers == gpui::Modifiers::none()
                                        || key.modifiers == gpui::Modifiers::shift())
                                    && !this.search_input.read(cx).is_composing()
                                {
                                    this.move_search(if key.modifiers.shift { -1 } else { 1 }, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(self.search_input.clone()),
                    )
                    .child(navigation(
                        "terminal-search-previous",
                        "↑",
                        "Previous match",
                        "Previous match (Shift+Enter)",
                        -1,
                    ))
                    .child(navigation(
                        "terminal-search-next",
                        "↓",
                        "Next match",
                        "Next match (Enter)",
                        1,
                    ))
                    .child(
                        Button::new("×")
                            .id("terminal-search-close")
                            .accessible_label("Close search")
                            .ghost()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.search_open = false;
                                this.focus_active_terminal_next_frame(window, cx);
                                cx.notify();
                            }))
                            .tooltip("Close search (Esc)"),
                    ),
            )
            .child(filters.child(count))
            .into_any_element()
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let (arrow, id, label) = if self.navigator_collapsed {
            ("›", "navigator-expand", "Expand navigator")
        } else {
            ("‹", "navigator-collapse", "Collapse navigator")
        };
        let toggle = div()
            .w(px(toolbar::ICON_BUTTON_WIDTH))
            .flex_shrink_0()
            .child(
                Button::new(arrow)
                    .id(id)
                    .accessible_label(label)
                    .secondary()
                    .size(ComponentSize::Small)
                    .full_width(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.navigator_collapsed = !this.navigator_collapsed;
                        this.mark_structure_changed();
                        cx.notify();
                    })),
            );
        if self.navigator_collapsed {
            return div()
                .id("session-navigator-collapsed")
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(theme.border())
                .px_2()
                .pt_2()
                .child(toggle)
                .into_any_element();
        }
        let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let bounds_sink = bounds.clone();
        let bounds_canvas = canvas(
            move |value, _, _| bounds_sink.set(Some(value)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        // Temporarily constrain the sidebar without overwriting the user's preferred width.
        let width = px(f32::from(self.navigator_width))
            .min((window.viewport_size().width - px(160.)).max(px(160.)));
        let filter = self.navigator_query.trim().to_lowercase();
        let mut has_results = false;
        let mut sessions = div()
            .id("session-navigator-tree")
            .accessibility(AccessibilityProps::new(Role::Tree).label("Terminal sessions"))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if !self.settings.named_workspaces.is_empty() {
            sessions = sessions.child(Label::new("Workspaces").muted(true));
            let mut workspaces = self.settings.named_workspaces.iter().collect::<Vec<_>>();
            workspaces.sort_by_key(|workspace| std::cmp::Reverse(workspace.last_opened_ms));
            for workspace in workspaces {
                if !filter.is_empty()
                    && !workspace.label.to_lowercase().contains(&filter)
                    && !workspace.id.to_lowercase().contains(&filter)
                {
                    continue;
                }
                has_results = true;
                let id = workspace.id.clone();
                let active = self
                    .active_named_workspace()
                    .is_some_and(|active| active.id == workspace.id);
                sessions = sessions.child(
                    div()
                        .id(format!("navigator-workspace-{}", workspace.id))
                        .h(px(28.0))
                        .px_2()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(theme.radius.sm))
                        .cursor_pointer()
                        .tab_index(0)
                        .accessibility(
                            AccessibilityProps::new(Role::TreeItem)
                                .label(format!("Workspace {}", workspace.label))
                                .selected(active),
                        )
                        .focus_visible({
                            let ring = theme.ring();
                            move |style| style.border_1().border_color(ring)
                        })
                        .bg(if active {
                            theme.primary().opacity(0.14)
                        } else {
                            theme.background()
                        })
                        .child(if active { "◆" } else { "◇" })
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(workspace.label.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            window.dispatch_action(
                                Box::new(InvokeCommand {
                                    command: format!("named:{id}"),
                                }),
                                cx,
                            );
                        }),
                );
            }
            sessions = sessions.child(Label::new("Sessions").muted(true));
        }
        for pane in &self.panes {
            let Some(stack_id) = find_tab_stack(self.layout.root(), &pane.id) else {
                continue;
            };
            let selected = pane.id == self.active_pane_id;
            let pane_id = pane.id.clone();
            let title = pane.title.clone();
            let remote = pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:");
            let (status_mark, status_color) = if !pane.status.is_running() {
                ("×", theme.danger())
            } else if pane.status.busy {
                ("◐", theme.warning())
            } else if pane.status.dirty {
                ("●", theme.primary())
            } else {
                ("○", theme.success())
            };
            let accessible_status = pane_status_label(&pane.lifecycle, pane.status);
            if !filter.is_empty()
                && !title.to_lowercase().contains(&filter)
                && !pane.shell.to_lowercase().contains(&filter)
                && !accessible_status.to_lowercase().contains(&filter)
            {
                continue;
            }
            has_results = true;
            let drag_pane_id = pane_id.clone();
            let drop_pane_id = pane_id.clone();
            sessions = sessions.child(
                div()
                    .id(format!("navigator-session-{}", pane.id))
                    .h(px(36.0))
                    .px_2()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(theme.radius.sm))
                    .bg(if selected {
                        theme.primary().opacity(0.14)
                    } else {
                        theme.background()
                    })
                    .cursor_pointer()
                    .tab_index(0)
                    .accessibility(
                        AccessibilityProps::new(Role::TreeItem)
                            .label(format!("{title}, {accessible_status}"))
                            .selected(selected),
                    )
                    .focus_visible({
                        let ring = theme.ring();
                        move |style| style.border_1().border_color(ring)
                    })
                    .hover(|style: gpui::StyleRefinement| style.bg(theme.secondary().opacity(0.2)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _| {
                            this.navigator_drag_pane = Some(drag_pane_id.clone());
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.dragging() {
                            this.move_navigator_tab(&drop_pane_id, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.navigator_drag_pane = None),
                    )
                    .child(
                        div()
                            .text_size(px(9.0))
                            .text_color(status_color)
                            .child(status_mark),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme.typography.text_sm))
                                    .text_color(theme.foreground())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(theme.muted_foreground())
                                    .child(if remote {
                                        format!("{} · remote · {accessible_status}", pane.shell)
                                    } else {
                                        format!("{} · {accessible_status}", pane.shell)
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_tab(
                            &DockTabSelection::new(stack_id.clone(), pane_id.clone()),
                            window,
                            cx,
                        );
                    })),
            );
        }
        if !has_results && !filter.is_empty() {
            sessions = div()
                .id("navigator-empty")
                .debug_selector(|| "navigator-empty".into())
                .accessibility(
                    AccessibilityProps::new(Role::Status)
                        .label("No matching sessions or workspaces"),
                )
                .px_2()
                .py_1()
                .child(Label::new("No matches").muted(true));
        }
        let sidebar = div()
            .w(width)
            .h_full()
            .px_2()
            .py_2()
            .bg(theme.background())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .text_size(px(theme.typography.text_sm))
                    .text_color(theme.muted_foreground())
                    .child(toggle)
                    .child("Navigator"),
            )
            .child(self.navigator_input.clone())
            .child(sessions);
        div()
            .id("session-navigator")
            .debug_selector(|| "session-navigator".into())
            .relative()
            .w(width + px(5.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .child(bounds_canvas)
            .child(sidebar)
            .child(
                div()
                    .id("session-navigator-resize-handle")
                    .w(px(5.0))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .bg(theme.border())
                    .hover(|style: gpui::StyleRefinement| style.bg(theme.primary().opacity(0.65)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {})
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if !event.dragging() {
                            return;
                        }
                        let Some(bounds) = bounds.get() else {
                            return;
                        };
                        let next = f32::from(event.position.x - bounds.origin.x).round().clamp(
                            f32::from(MIN_NAVIGATOR_WIDTH),
                            f32::from(MAX_NAVIGATOR_WIDTH),
                        ) as u16;
                        if next != this.navigator_width {
                            this.navigator_width = next;
                            this.mark_structure_changed();
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.render_header_with_chrome(
            needs_client_titlebar(window.window_decorations(), window.is_fullscreen()),
            window,
            cx,
        )
    }

    #[cfg(target_os = "windows")]
    fn render_application_menubar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx).clone();
        let mut bar = div()
            .id("application-menubar")
            .debug_selector(|| "application-menubar".into())
            .flex()
            .flex_shrink_0()
            .h(px(32.0))
            .w_full()
            .items_center()
            .bg(theme.background())
            .text_color(theme.foreground())
            .border_b_1()
            .border_color(theme.border());
        // Keep the native caption controls and a drag region reachable on narrow screens.
        let compact = window.viewport_size().width < px(680.)
            || self.toolbar_menu == Some(ToolbarMenuKind::ApplicationList);
        let menus = if compact {
            let kind = match self.toolbar_menu {
                Some(kind @ ToolbarMenuKind::Application(_)) => kind,
                _ => ToolbarMenuKind::ApplicationList,
            };
            vec![(kind, SharedString::from("Menu"))]
        } else {
            application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .into_iter()
            .enumerate()
            .map(|(index, menu)| (ToolbarMenuKind::Application(index), menu.name))
            .collect()
        };
        for (index, (kind, name)) in menus.into_iter().enumerate() {
            let open = self.toolbar_menu == Some(kind);
            let hover = theme.secondary();
            let label = div()
                .id(SharedString::from(format!("application-menu-{index}")))
                .debug_selector(move || format!("guic-button-application-menu-{index}"))
                .accessibility(
                    AccessibilityProps::new(Role::Button)
                        .label(name.clone())
                        .expanded(open),
                )
                .h(px(31.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .bg(if open { hover } else { theme.background() })
                .hover(move |style| style.bg(hover))
                .tab_index(0)
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_toolbar_menu(kind, window, cx);
                }));
            let bounds = Rc::new(Cell::new(None));
            let content = open.then(|| self.render_toolbar_menu(compact, bounds.clone(), cx));
            bar = bar.child(toolbar_popover(label, content, bounds, false));
        }
        bar = bar.child(windows_caption_drag(
            self.active_named_workspace()
                .map(|workspace| workspace.label.clone()),
        ));
        if !window.is_fullscreen() {
            for (id, label, glyph, area) in [
                (
                    "windows-caption-minimize",
                    "Minimize window",
                    "\u{e921}",
                    gpui::WindowControlArea::Min,
                ),
                (
                    "windows-caption-maximize",
                    if window.is_maximized() {
                        "Restore window"
                    } else {
                        "Maximize window"
                    },
                    if window.is_maximized() {
                        "\u{e923}"
                    } else {
                        "\u{e922}"
                    },
                    gpui::WindowControlArea::Max,
                ),
                (
                    "windows-caption-close",
                    "Close window",
                    "\u{e8bb}",
                    gpui::WindowControlArea::Close,
                ),
            ] {
                let close = id == "windows-caption-close";
                let hover = if close {
                    gpui::rgb(0xc42b1c).into()
                } else {
                    theme.secondary()
                };
                bar = bar.child(
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .accessibility(AccessibilityProps::new(Role::Button).label(label))
                        .window_control_area(area)
                        .w(px(46.0))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family("Segoe MDL2 Assets")
                        .text_size(px(10.0))
                        .hover(move |style| style.bg(hover))
                        .child(glyph)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            match area {
                                gpui::WindowControlArea::Min => window.minimize_window(),
                                gpui::WindowControlArea::Max => {
                                    window.zoom_window();
                                    window.refresh();
                                }
                                gpui::WindowControlArea::Close => this.execute_command(
                                    WorkspaceCommand::CloseWindow.id(),
                                    window,
                                    cx,
                                ),
                                _ => {}
                            }
                            cx.stop_propagation();
                        })),
                );
            }
        }
        bar.into_any_element()
    }

    fn render_header_with_chrome(
        &self,
        client_titlebar: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let controls = window.window_controls();
        let maximized = window.is_maximized();
        let title = self.active_named_workspace().map_or_else(
            || "Muxt".to_string(),
            |workspace| format!("{} — Muxt", workspace.label),
        );
        let title_region = if client_titlebar {
            div()
                .id("window-titlebar-drag")
                .debug_selector(|| "window-titlebar-drag".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .text_color(theme.foreground())
                .text_size(px(13.0))
                .child(div().truncate().child(title))
                // Only this region starts a compositor move. Controls are siblings,
                // so pressing a button never starts a move or toggles maximization.
                .on_mouse_down(MouseButton::Left, move |event, window, _| {
                    if event.click_count == 2 {
                        if controls.maximize && window.is_resizable() {
                            window.zoom_window();
                        }
                    } else {
                        window.start_window_move();
                    }
                })
                .on_mouse_down(MouseButton::Right, move |event, window, _| {
                    if controls.window_menu {
                        window.show_window_menu(event.position);
                    }
                })
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        };
        let mut header = div()
            .debug_selector(|| "workspace-header".to_string())
            .bg(theme.muted())
            .w_full()
            .h(px(32.0))
            .min_w_0()
            .px_2()
            .border_b_1()
            .border_color(theme.border())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.0));
        let available =
            window.viewport_size().width - if client_titlebar { px(144.) } else { px(0.) };
        let compact = available < px(if self.pane_zoomed { 520. } else { 420. });
        let divider = theme.border();
        if available >= px(600.) {
            header = header
                .child(self.toolbar_control(Tool::Navigator, true, window, cx))
                .child(self.toolbar_control(Tool::Files, true, window, cx))
                .child(div().mx_1().w(px(1.)).h(px(16.)).bg(divider))
                .child(self.toolbar_control(Tool::Commands, available < px(800.), window, cx));
        }
        header = header.child(title_region);
        if self.pane_zoomed {
            header = header.child(self.toolbar_control(Tool::Restore, compact, window, cx));
        }
        for tool in [Tool::New, Tool::Split, Tool::Find, Tool::More] {
            header = header.child(self.toolbar_control(tool, compact, window, cx));
        }
        if client_titlebar {
            if controls.minimize && window.is_minimizable() {
                header = header.child(
                    Button::new("−")
                        .id("window-minimize")
                        .accessible_label("Minimize window")
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(|_, window, _| window.minimize_window())
                        .tooltip("Minimize window"),
                );
            }
            if controls.maximize && window.is_resizable() {
                let label = if maximized {
                    "Restore window"
                } else {
                    "Maximize window"
                };
                header = header.child(
                    Button::new(if maximized { "❐" } else { "□" })
                        .id("window-maximize")
                        .accessible_label(label)
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(|_, window, _| {
                            window.zoom_window();
                            window.refresh();
                        })
                        .tooltip(label),
                );
            }
            header = header.child(
                Button::new("×")
                    .id("window-close")
                    .accessible_label("Close window")
                    .secondary()
                    .size(ComponentSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(WorkspaceCommand::CloseWindow.id(), window, cx);
                    }))
                    .tooltip("Close window"),
            );
        }
        header.into_any_element()
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pending_confirmation.take() {
            Some(PendingConfirmation::DeleteLocal(_)) => {
                self.focus_sftp_explorer(sftp_explorer::Side::Local, window, cx)
            }
            Some(PendingConfirmation::DeleteRemote(_)) => {
                self.focus_sftp_explorer(sftp_explorer::Side::Remote, window, cx)
            }
            Some(PendingConfirmation::ImportSettings { .. })
                if self.info_dialog == Some(InfoDialog::Settings) =>
            {
                self.settings_search_input
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            }
            Some(PendingConfirmation::DeleteProfile(_)) => self.focus_profile_dialog(window, cx),
            _ => self.focus_active_terminal_next_frame(window, cx),
        }
        cx.notify();
    }

    fn render_confirmation(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(confirmation) = &self.pending_confirmation {
            let selection = match confirmation {
                PendingConfirmation::ImportSettings { file, .. } => Some(file.clone()),
                PendingConfirmation::LaunchPane { command, shell, .. } => {
                    Some(format!("{}\n{}", command.title(), shell.escape_debug()))
                }
                PendingConfirmation::RunTask(id) | PendingConfirmation::LaunchTemplate(id) => {
                    Some(id.escape_debug().to_string())
                }
                PendingConfirmation::OpenLink(url) => Some(url.escape_debug().to_string()),
                PendingConfirmation::Paste { pane_id, text } => {
                    let title = self
                        .panes
                        .iter()
                        .find(|pane| &pane.id == pane_id)
                        .map(|pane| pane.title.as_str())
                        .unwrap_or("Closed terminal");
                    Some(paste_preview(title, text))
                }

                PendingConfirmation::DeleteLocal(items) => Some(sftp_explorer::deletion_label(
                    items.iter().map(|(path, directory)| {
                        (
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                            *directory,
                        )
                    }),
                )),
                PendingConfirmation::DeleteRemote(items) => Some(sftp_explorer::deletion_label(
                    items.iter().map(|(path, directory)| {
                        (
                            path.as_str()
                                .rsplit('/')
                                .next()
                                .unwrap_or_default()
                                .to_owned(),
                            *directory,
                        )
                    }),
                )),
                _ => None,
            };
            let (title, description, confirm) = match confirmation {
                PendingConfirmation::Command(WorkspaceCommand::CloseWindow) => (
                    "Close this window?",
                    "Running processes and transfers in this window will stop. Workspace metadata will be saved.",
                    "Close Window",
                ),
                PendingConfirmation::Command(WorkspaceCommand::Quit) => (
                    "Quit Muxt?",
                    "Running processes and transfers in all windows will stop. Workspace metadata will be saved.",
                    "Quit",
                ),
                PendingConfirmation::Command(WorkspaceCommand::ForceCloseTerminal) => (
                    "Force close process?",
                    "Unsaved process state may be lost. This cannot be undone.",
                    "Force Close",
                ),
                PendingConfirmation::Command(WorkspaceCommand::ResetWorkspace) => (
                    "Reset workspace?",
                    "All current panes will be closed and replaced with one terminal.",
                    "Reset Workspace",
                ),
                PendingConfirmation::ClosePane(_) => (
                    "Close running terminal?",
                    "The terminal still has a running process. Closing it will terminate the session.",
                    "Close Terminal",
                ),
                PendingConfirmation::ClosePanes(selections) => (
                    "Close running terminals?",
                    if selections.len() == 1 {
                        "One selected terminal still has a running process. Closing it will terminate the session."
                    } else {
                        "Some selected terminals still have running processes. Closing them will terminate those sessions."
                    },
                    "Close Terminals",
                ),
                PendingConfirmation::Paste { .. } => (
                    "Paste multiple lines?",
                    "The clipboard contains multiple lines. Review the destination before sending it to the terminal.",
                    "Paste",
                ),
                PendingConfirmation::OpenLink(_) => (
                    "Open external link?",
                    "This target was supplied by terminal output. Continue only if you trust its source.",
                    "Open Link",
                ),
                PendingConfirmation::ImportSettings { .. } => (
                    "Replace current settings?",
                    "Import only trusted files. Settings can run programs, set shell environments and start SSH connections. Missing fields use their defaults.",
                    "Import Settings",
                ),
                PendingConfirmation::DeleteProfile(_) => (
                    "Delete remote profile?",
                    "Existing terminal panes keep their current process, but this profile will no longer be available for new connections.",
                    "Delete Profile",
                ),
                PendingConfirmation::LaunchPane { .. } => (
                    "Start this session?",
                    "This action starts the displayed command or profile. Only continue if you trust the workspace and its working directory.",
                    "Start Session",
                ),
                PendingConfirmation::RunTask(_) => (
                    "Run task profile?",
                    "This launches the configured executable with its explicit argument array, environment, and working directory.",
                    "Run Task",
                ),
                PendingConfirmation::LaunchTemplate(_) => (
                    "Launch workspace template?",
                    "This opens a new window and starts every configured local, task, or remote profile in the template.",
                    "Launch Workspace",
                ),
                PendingConfirmation::SwitchWorkspace(_) => (
                    "Switch workspace?",
                    "The current workspace is saved first. Its running processes are then closed before the selected workspace starts.",
                    "Switch Workspace",
                ),
                PendingConfirmation::DeleteLocal(_) => (
                    "Delete local item?",
                    "This permanently deletes the selection. Folders and all their contents will be deleted. This action cannot be undone.",
                    "Delete",
                ),
                PendingConfirmation::DeleteRemote(_) => (
                    "Delete remote selection?",
                    "This permanently deletes the selection from the remote host, including all contents of selected folders. This action cannot be undone.",
                    "Delete",
                ),
                PendingConfirmation::Command(WorkspaceCommand::ImportWorkspace) => (
                    "Import workspace?",
                    "This closes current processes and opens a new named workspace from the clipboard. Local shells start in the supplied directories. Import only trusted snapshots.",
                    "Import Workspace",
                ),
                PendingConfirmation::Command(WorkspaceCommand::RestoreWorkspace) => (
                    "Restore saved workspace?",
                    "This closes current processes and replaces unsaved changes with the saved layout.",
                    "Restore Workspace",
                ),
                PendingConfirmation::Command(WorkspaceCommand::RecoverWorkspace) => (
                    "Recover workspace backup?",
                    "The current layout will be replaced with the last valid atomic backup if one is available.",
                    "Recover Backup",
                ),
                _ => (
                    "Confirm action?",
                    "This action may discard state.",
                    "Continue",
                ),
            };
            let description = selection.map_or_else(
                || description.to_owned(),
                |selection| format!("{selection}\n\n{description}"),
            );
            return Dialog::new("terminal-workspace-confirm")
                .open(true)
                .title(title)
                .description(description)
                .primary_label(confirm)
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| {
                    if let Some(confirmation) = this.pending_confirmation.take() {
                        match confirmation {
                            PendingConfirmation::Command(WorkspaceCommand::CloseWindow) => {
                                this.close_window(window, cx);
                            }
                            PendingConfirmation::Command(WorkspaceCommand::Quit)
                                if this.persist_all_before_quit(cx) =>
                            {
                                cx.quit();
                            }
                            PendingConfirmation::Command(WorkspaceCommand::ForceCloseTerminal) => {
                                this.force_close_active(cx)
                            }
                            PendingConfirmation::Command(WorkspaceCommand::ResetWorkspace) => {
                                this.reset_workspace(cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::ClosePane(selection) => {
                                this.close_pane_now(&selection, window, cx);
                            }
                            PendingConfirmation::ClosePanes(selections) => {
                                this.close_panes_now(&selections, window, cx);
                            }
                            PendingConfirmation::Paste { pane_id, text } => {
                                this.paste_text(&pane_id, &text, cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::OpenLink(url) => {
                                cx.open_url(&url);
                                this.status = SharedString::from("Opened confirmed external link");
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::ImportSettings { settings, .. } => {
                                let result = settings_path().and_then(|path| {
                                    this.install_imported_settings(*settings, &path, cx)
                                });
                                if let Err(error) = result {
                                    this.settings_feedback(
                                        format!("Settings import failed: {error}"),
                                        cx,
                                    );
                                }
                                if this.info_dialog == Some(InfoDialog::Settings) {
                                    this.settings_search_input
                                        .read(cx)
                                        .focus_handle(cx)
                                        .focus(window, cx);
                                }
                            }
                            PendingConfirmation::DeleteProfile(profile_id) => {
                                this.delete_profile(&profile_id, cx);
                                this.focus_profile_dialog(window, cx);
                            }
                            PendingConfirmation::LaunchPane {
                                command,
                                pane_id,
                                shell,
                            } => {
                                if this.launch_target(command)
                                    == Some((pane_id.as_str(), shell.as_str()))
                                {
                                    this.launch_pane(command, window, cx);
                                } else {
                                    this.status =
                                        "Session changed. Select the tab and try again.".into();
                                }
                            }
                            PendingConfirmation::RunTask(profile_id) => {
                                this.run_task(&profile_id, window, cx);
                            }
                            PendingConfirmation::LaunchTemplate(template_id) => {
                                this.launch_workspace_template(&template_id, cx);
                            }
                            PendingConfirmation::SwitchWorkspace(workspace_id) => {
                                this.switch_named_workspace(&workspace_id, cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::DeleteLocal(items) => {
                                this.focus_sftp_explorer(sftp_explorer::Side::Local, window, cx);
                                this.run_local_sftp_operation(
                                    sftp_explorer::LocalOperation::Delete(items),
                                    cx,
                                );
                            }
                            PendingConfirmation::DeleteRemote(items) => {
                                this.focus_sftp_explorer(sftp_explorer::Side::Remote, window, cx);
                                this.run_sftp_mutation(SftpOperation::DeleteItems(items), cx);
                            }
                            PendingConfirmation::Command(WorkspaceCommand::ImportWorkspace) => {
                                this.import_workspace(cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::Command(WorkspaceCommand::RestoreWorkspace) => {
                                this.restore_saved_workspace(cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            PendingConfirmation::Command(WorkspaceCommand::RecoverWorkspace) => {
                                this.recover_workspace_backup(cx);
                                this.focus_active_terminal_next_frame(window, cx);
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                }))
                .on_cancel(cx.listener(|this, _, window, cx| this.cancel_confirmation(window, cx)))
                .into_any_element();
        }
        gpui::Empty.into_any_element()
    }

    fn render_prompt(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(prompt) = &self.sftp_prompt {
            let create = matches!(
                prompt,
                SftpPrompt::CreateDirectory | SftpPrompt::LocalCreateDirectory(_)
            );
            return Dialog::new("sftp-name-dialog")
                .open(true)
                .title(if create {
                    "Create folder"
                } else {
                    "Rename item"
                })
                .description("Enter a file or folder name without path separators.")
                .autofocus_target(self.sftp_input.read(cx).focus_handle(cx))
                .content(self.sftp_input.clone())
                .primary_label(if create { "Create" } else { "Rename" })
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| {
                    this.commit_sftp_prompt(window, cx);
                }))
                .on_cancel(cx.listener(|this, _, window, cx| {
                    this.take_sftp_prompt(window, cx);
                }))
                .into_any_element();
        }
        if let Some(prompt) = self.workspace_name_prompt {
            return Dialog::new("workspace-name-dialog")
                .open(true)
                .title(if prompt == WorkspaceNamePrompt::Create {
                    "Create named workspace"
                } else {
                    "Rename workspace"
                })
                .description("Names are stored in settings; terminal content and command input are never included in snapshots.")
                .autofocus_target(self.workspace_name_input.read(cx).focus_handle(cx))
                .content(self.workspace_name_input.clone())
                .primary_label(if prompt == WorkspaceNamePrompt::Create { "Create" } else { "Rename" })
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| {
                    this.commit_workspace_name(window, cx);
                }))
                .on_cancel(cx.listener(|this, _, window, cx| {
                    this.workspace_name_prompt = None;
                    this.focus_active_terminal_next_frame(window, cx);
                    cx.notify();
                }))
                .into_any_element();
        }
        if self.rename_open {
            return Dialog::new("terminal-tab-rename-dialog")
                .open(true)
                .title("Rename tab")
                .description("Choose a concise name of up to 128 characters.")
                .autofocus_target(self.rename_input.read(cx).focus_handle(cx))
                .content(self.rename_input.clone())
                .primary_label("Rename")
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| {
                    this.commit_tab_rename(window, cx);
                }))
                .on_cancel(cx.listener(|this, _, window, cx| {
                    this.rename_open = false;
                    this.focus_active_terminal_next_frame(window, cx);
                    cx.notify();
                }))
                .into_any_element();
        }
        if self.profile_dialog.is_some() {
            return self.render_profile_dialog(window, cx);
        }
        if let Some(protocol) = self.remote_protocol {
            let protocol_label = match protocol {
                RemoteProtocol::Ssh => "SSH",
                RemoteProtocol::Sftp => "SFTP",
                RemoteProtocol::Tmux => "tmux Session",
                RemoteProtocol::Project => "Project Directory",
            };
            return Dialog::new("terminal-quick-connect-dialog")
                .open(true)
                .title(format!("Quick Connect {protocol_label}"))
                .description(match protocol {
                    RemoteProtocol::Tmux => "Enter a new tmux session name. The session is created only after this explicit action.",
                    RemoteProtocol::Project => "Enter an existing project directory. It opens in a separately persisted window.",
                    RemoteProtocol::Ssh | RemoteProtocol::Sftp => "Enter user@host, host:port, or user@[IPv6]:port. OpenSSH retains authority over authentication and host trust.",
                })
                .autofocus_target(self.remote_input.read(cx).focus_handle(cx))
                .content(self.remote_input.clone())
                .primary_label(if protocol == RemoteProtocol::Project { "Open" } else { "Connect" })
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| {
                    this.commit_quick_connect(window, cx);
                }))
                .on_cancel(cx.listener(|this, _, window, cx| {
                    this.remote_protocol = None;
                    this.focus_active_terminal_next_frame(window, cx);
                    cx.notify();
                }))
                .into_any_element();
        }
        gpui::Empty.into_any_element()
    }

    fn render_info_dialog(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.info_dialog else {
            return div().into_any_element();
        };
        if dialog == InfoDialog::Settings && self.settings_error.is_none() {
            return self.render_settings_dialog(window, cx);
        }
        if dialog == InfoDialog::LocalFiles {
            return self.render_local_files(cx);
        }
        if dialog == InfoDialog::SftpBrowser {
            return self.render_sftp_browser(cx);
        }
        let settings_location = settings_path()
            .map_or_else(|error| error.to_string(), |path| path.display().to_string());
        let (id, title, description, content, primary) = match dialog {
            InfoDialog::About => (
                "terminal-workspace-about",
                "About Muxt",
                None,
                format!(
                    "Version {}\nRelease Date {}\nCopyright © Shintaro Ito",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("MUXT_RELEASE_DATE").unwrap_or("Unreleased")
                ),
                None,
            ),
            InfoDialog::Settings => (
                "terminal-workspace-settings",
                "Settings",
                Some(
                    if self
                        .settings_error
                        .as_ref()
                        .is_some_and(|error| error.starts_with("Unsaved settings:"))
                    {
                        "Another editor changed the settings file. Reload discards this window's unsaved edits and keeps the file on disk."
                    } else if self.settings_error.is_some() {
                        "The settings file is invalid. Review the error or replace it with safe defaults."
                    } else {
                        "Settings are stored as validated JSON. Safe visual changes apply to the workspace immediately."
                    },
                ),
                self.settings_error.as_ref().map_or_else(
                    || settings_location.clone(),
                    |error| format!("{error}\n\n{settings_location}"),
                ),
                Some(
                    if self
                        .settings_error
                        .as_ref()
                        .is_some_and(|error| error.starts_with("Unsaved settings:"))
                    {
                        "Discard Edits and Reload"
                    } else if self.settings_error.is_some() {
                        "Reset to Defaults"
                    } else {
                        "Copy Path"
                    },
                ),
            ),
            InfoDialog::Diagnostics => (
                "terminal-workspace-diagnostics",
                "Diagnostics",
                Some("Copy this redacted summary when reporting an operational problem."),
                self.diagnostics_report(),
                Some("Copy Diagnostics"),
            ),
            InfoDialog::KeyboardShortcuts => (
                "terminal-workspace-keyboard-shortcuts",
                "Keyboard Shortcuts",
                Some(
                    "Configured shortcuts are shown below. Unbound commands remain available from menus and the command palette.",
                ),
                self.keyboard_shortcuts_report(),
                Some("Copy Shortcuts"),
            ),
            InfoDialog::LocalFiles => unreachable!("Local files render independently"),
            InfoDialog::SftpBrowser => (
                "sftp-browser-unavailable",
                "SFTP Browser",
                Some("The SFTP browser state is unavailable."),
                String::new(),
                None,
            ),
        };
        let mut dialog = Dialog::new(id)
            .open(true)
            .title(title)
            .content(
                div()
                    .id("info-dialog-scroll")
                    .debug_selector(|| "info-dialog-scroll".to_string())
                    .max_h(
                        (window.viewport_size().height - px(240.0))
                            .max(px(0.0))
                            .min(px(480.0)),
                    )
                    .overflow_y_scroll()
                    .child(Label::new(content)),
            )
            .secondary_label("Close")
            .on_cancel(cx.listener(|this, _, window, cx| {
                this.info_dialog = None;
                this.focus_active_terminal_next_frame(window, cx);
                cx.notify();
            }));
        if let Some(description) = description {
            dialog = dialog.description(description);
        }
        if let Some(primary) = primary {
            dialog =
                dialog
                    .primary_label(primary)
                    .on_confirm(cx.listener(|this, _, window, cx| {
                        match this.info_dialog {
                            Some(InfoDialog::Settings)
                                if this.settings_error.as_ref().is_some_and(|error| {
                                    error.starts_with("Unsaved settings:")
                                }) =>
                            {
                                this.settings_error = None;
                                this.settings_modified = None;
                                this.settings_check_deadline = Instant::now();
                                this.reload_settings_if_changed(cx);
                            }
                            Some(InfoDialog::Settings) if this.settings_error.is_some() => {
                                match settings_path().and_then(|path| {
                                    AppSettings::default().replace_explicitly(&path)
                                }) {
                                    Ok(()) => {
                                        this.settings_modified = None;
                                        this.settings_check_deadline = Instant::now();
                                        this.reload_settings_if_changed(cx);
                                    }
                                    Err(error) => {
                                        this.status = SharedString::from(format!(
                                            "Settings reset failed: {error}"
                                        ));
                                    }
                                }
                            }
                            Some(InfoDialog::Settings) => {
                                if let Ok(path) = settings_path() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        path.display().to_string(),
                                    ));
                                    this.status = SharedString::from("Copied settings path");
                                }
                            }
                            Some(InfoDialog::Diagnostics) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.diagnostics_report(),
                                ));
                                this.status = SharedString::from("Copied diagnostics");
                            }
                            Some(InfoDialog::KeyboardShortcuts) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.keyboard_shortcuts_report(),
                                ));
                                this.status = SharedString::from("Copied keyboard shortcuts");
                            }
                            _ => {}
                        }
                        this.info_dialog = None;
                        this.focus_active_terminal_next_frame(window, cx);
                        cx.notify();
                    }));
        }
        dialog.into_any_element()
    }

    fn diagnostics_report(&self) -> String {
        let settings = settings_path()
            .map_or_else(|error| error.to_string(), |path| path.display().to_string());
        let snapshot = self.snapshot_path.display().to_string();
        let shell = self
            .active_pane()
            .map_or("none", |pane| pane.shell.as_ref());
        let (log_path, log_tail) = self.diagnostic_logger.as_ref().map_or_else(
            || ("unavailable".to_string(), String::new()),
            |logger| {
                (
                    logger.path().display().to_string(),
                    logger.redacted_tail().unwrap_or_else(|error| {
                        format!("Diagnostic log could not be read: {error}")
                    }),
                )
            },
        );
        let mut report = format!(
            "Muxt {}\nplatform: {} {}\nbackend: GPUI/GUIC\nactive shell/profile: {}\npanes: {}\nOpenSSH ssh: {}\nOpenSSH sftp: {}\nfont request: {} {}pt weight {} line-height {}% ligatures {}\nfont fallback policy: installed platform monospace fallback with per-glyph shaping fallback\nsettings: {}\nworkspace snapshot: {}\ndebug logging: {}\ndiagnostic log: {}",
            env!("CARGO_PKG_VERSION"),
            env::consts::OS,
            env::consts::ARCH,
            shell,
            self.panes.len(),
            find_executable("ssh").is_some(),
            find_executable("sftp").is_some(),
            if self.settings.terminal_font_family.is_empty() {
                "platform monospace"
            } else {
                self.settings.terminal_font_family.as_str()
            },
            self.terminal_font_size,
            self.settings.terminal_font_weight,
            self.settings.terminal_line_height_percent,
            self.settings.terminal_ligatures,
            settings,
            snapshot,
            self.settings.debug_logging || self.settings.performance_tracing_enabled,
            log_path,
        );
        if !log_tail.is_empty() {
            report.push_str("\n\nRecent redacted diagnostic events:\n");
            report.push_str(&log_tail);
        }
        report
    }

    fn apply_setting(
        &mut self,
        operation: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.apply_local_action(operation, target, window, cx) {
            return;
        }
        if self.apply_sftp_explorer_action(operation, target, window, cx) {
            return;
        }
        match operation {
            "sftp.local_up" | "sftp.local_open" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    let path = if operation == "sftp.local_up" {
                        browser
                            .local_path
                            .parent()
                            .unwrap_or(&browser.local_path)
                            .to_path_buf()
                    } else if browser
                        .local_entries
                        .iter()
                        .any(|entry| entry.name == target && entry.directory && !entry.symlink)
                    {
                        browser.local_path.join(target)
                    } else {
                        return;
                    };
                    browser.local_path = path;
                    self.refresh_sftp_local(cx);
                }
                return;
            }
            "sftp.local_refresh" => {
                self.refresh_sftp_local(cx);
                return;
            }
            "sftp.refresh" => {
                self.refresh_sftp_browser(cx);
                return;
            }
            "sftp.hidden" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.toggle_hidden();
                }
                self.prune_sftp_selection(sftp_explorer::Side::Local);
                self.prune_sftp_selection(sftp_explorer::Side::Remote);
                cx.notify();
                return;
            }
            "sftp.sort" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.cycle_sort();
                }
                cx.notify();
                return;
            }
            "sftp.decision" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.cycle_transfer_decision();
                }
                cx.notify();
                return;
            }
            "sftp.up" => {
                self.navigate_sftp(None, cx);
                return;
            }
            "sftp.open" => {
                self.navigate_sftp(Some(target), cx);
                return;
            }
            "sftp.mkdir" => {
                self.begin_sftp_prompt(SftpPrompt::CreateDirectory, String::new(), window, cx);
                return;
            }
            "sftp.rename" => {
                if let Some(browser) = self.sftp_browser.as_ref()
                    && let Ok(path) = browser.remote_path.join(target)
                {
                    self.begin_sftp_prompt(SftpPrompt::Rename(path), target.into(), window, cx);
                }
                return;
            }
            "sftp.delete" => {
                if let Some(browser) = self.sftp_browser.as_ref()
                    && let Some(entry) = browser.entries.iter().find(|entry| entry.name == target)
                    && let Ok(path) = browser.remote_path.join(target)
                {
                    self.pending_confirmation = Some(PendingConfirmation::DeleteRemote(vec![(
                        path,
                        entry.directory && !entry.symlink,
                    )]));
                    cx.notify();
                }
                return;
            }
            "sftp.download" => {
                if let Some(entry) = self
                    .sftp_browser
                    .as_ref()
                    .and_then(|browser| browser.entries.iter().find(|entry| entry.name == target))
                    .cloned()
                    && !entry.directory
                    && !entry.symlink
                {
                    self.queue_sftp_download(&entry.name, entry.size, cx);
                }
                return;
            }
            "sftp.upload" => {
                self.choose_sftp_uploads(cx);
                return;
            }
            "sftp.upload_path" => {
                self.queue_sftp_upload(PathBuf::from(target), cx);
                return;
            }
            "sftp.local_directory" => {
                self.choose_sftp_local_directory(cx);
                return;
            }
            "sftp.cancel" => {
                if let Ok(id) = target.parse() {
                    self.cancel_sftp_transfer(id, cx);
                }
                return;
            }
            "sftp.retry" => {
                if let Ok(id) = target.parse() {
                    self.retry_sftp_transfer(id, cx);
                }
                return;
            }
            "sftp.cleanup" => {
                if let Ok(id) = target.parse()
                    && !self.sftp_cancellations.contains_key(&id)
                    && let Some(path) = self.sftp_download_destinations.get(&id)
                {
                    match fs::remove_file(path.directory.path().join("payload")) {
                        Ok(()) => {
                            self.sftp_download_destinations.remove(&id);
                            if let Some(browser) = self.sftp_browser.as_mut() {
                                browser.transfers.remove_finished(id);
                            }
                            self.status = SharedString::from("Removed partial download");
                        }
                        Err(error) => {
                            self.status = SharedString::from(format!(
                                "Could not remove partial download: {error}"
                            ));
                        }
                    }
                }
                cx.notify();
                return;
            }
            "sftp.terminal" => {
                if let Some(profile_id) = self
                    .sftp_browser
                    .as_ref()
                    .filter(|browser| {
                        self.ssh_profiles
                            .iter()
                            .any(|profile| browser.matches_profile(profile))
                    })
                    .map(|browser| browser.profile_id.clone())
                {
                    self.close_sftp_browser(window, cx);
                    self.open_remote(&profile_id, true, cx);
                    self.focus_active_terminal_next_frame(window, cx);
                }
                return;
            }
            "navigator.toggle" => {
                self.navigator_visible = !self.navigator_visible;
                self.settings.navigator_visible = self.navigator_visible;
            }
            "navigator.collapse" => {
                self.navigator_collapsed = !self.navigator_collapsed;
            }
            "font.decrease" => {
                self.terminal_font_size = self.terminal_font_size.saturating_sub(1).max(8);
                self.settings.terminal_font_size = self.terminal_font_size;
            }
            "font.increase" => {
                self.terminal_font_size = self.terminal_font_size.saturating_add(1).min(48);
                self.settings.terminal_font_size = self.terminal_font_size;
            }
            "font.reset" => {
                self.terminal_font_size = 14;
                self.settings.terminal_font_size = 14;
            }
            "font.weight" => {
                if let Ok(value @ (300 | 400 | 600 | 700)) = target.parse() {
                    self.settings.terminal_font_weight = value;
                }
            }
            "font.line_height" => {
                if let Ok(value @ (100 | 110 | 125 | 150)) = target.parse() {
                    self.settings.terminal_line_height_percent = value;
                }
            }
            "font.ligatures" => {
                self.settings.terminal_ligatures = !self.settings.terminal_ligatures;
            }
            "theme.set" => {
                self.settings.theme = match target {
                    "dark" => ThemePreference::Dark,
                    "light" => ThemePreference::Light,
                    "contrast-dark" => ThemePreference::HighContrastDark,
                    "contrast-light" => ThemePreference::HighContrastLight,
                    _ => return,
                };
                cx.set_global(configured_theme(self.settings.theme));
            }
            "motion.toggle" => self.settings.reduced_motion = !self.settings.reduced_motion,
            "bell.toggle" => {
                self.settings.bell_behavior = match self.settings.bell_behavior {
                    BellBehavior::None => BellBehavior::Visual,
                    BellBehavior::Visual => BellBehavior::None,
                };
            }
            "scrollback.set" => {
                let Ok(value @ 0..=1_000_000) = target.parse() else {
                    return;
                };
                self.settings.scrollback_lines = value;
            }
            "width.set" => {
                let Ok(value @ (1 | 2)) = target.parse() else {
                    return;
                };
                self.settings.ambiguous_width = value;
            }
            "cursor.set" => {
                self.settings.cursor = match target {
                    "application" => CursorPreference::Application,
                    "block" => CursorPreference::Block,
                    "underline" => CursorPreference::Underline,
                    "bar" => CursorPreference::Bar,
                    _ => return,
                };
            }
            "close_confirmation.toggle" => {
                self.settings.confirm_close_running = !self.settings.confirm_close_running;
            }
            "paste_confirmation.toggle" => {
                self.settings.confirm_multiline_paste = !self.settings.confirm_multiline_paste;
            }
            "copy_on_select.toggle" => {
                self.settings.copy_on_select = !self.settings.copy_on_select;
            }
            "login_shell.toggle" => {
                self.settings.login_shell = !self.settings.login_shell;
            }
            "notifications.toggle" => {
                self.settings.terminal_notifications = !self.settings.terminal_notifications;
            }
            "debug_logging.toggle" => {
                self.settings.debug_logging = !self.settings.debug_logging;
                self.reconfigure_diagnostic_logger();
            }
            "crash_reports.toggle" => {
                self.settings.crash_reports_enabled = !self.settings.crash_reports_enabled;
                let enabled = self.settings.crash_reports_enabled;
                if let Err(error) = configure_crash_reports(enabled) {
                    self.settings.crash_reports_enabled = false;
                    self.status = SharedString::from(format!(
                        "Crash reporting could not be enabled: {error}"
                    ));
                }
            }
            "performance_tracing.toggle" => {
                self.settings.performance_tracing_enabled =
                    !self.settings.performance_tracing_enabled;
                self.reconfigure_diagnostic_logger();
            }
            "profile.add" => {
                self.edit_remote_profile(None, window, cx);
                return;
            }
            "profile.edit" => {
                self.edit_remote_profile(Some(target), window, cx);
                return;
            }
            "profile.duplicate" => self.duplicate_profile(target),
            "profile.move_up" => self.move_profile(target, -1),
            "profile.move_down" => self.move_profile(target, 1),
            "profile.cycle_style" => self.cycle_profile_style(target),
            "profile.notifications" => self.toggle_profile_notifications(target),
            "profile.reconnect" => self.cycle_profile_reconnect(target),
            "profile.keepalive" => self.cycle_profile_keepalive(target),
            "profile.startup" => self.toggle_profile_startup(target),
            "profile.delete" => {
                self.pending_confirmation = Some(PendingConfirmation::DeleteProfile(target.into()));
                cx.notify();
                return;
            }
            "ssh.open_config" => {
                self.open_ssh_config(cx);
                return;
            }
            _ => {
                self.status =
                    SharedString::from(format!("Unknown settings operation: {operation}"));
                cx.notify();
                return;
            }
        }
        self.ssh_profiles = self.settings.merged_ssh_profiles();
        self.persist_settings();
        self.refresh_application_menus(cx);
        self.mark_structure_changed();
        cx.notify();
    }

    fn duplicate_profile(&mut self, profile_id: &str) {
        let Some(mut profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            self.status = SharedString::from(format!("SSH profile not found: {profile_id}"));
            return;
        };
        let base_id = format!("{}-copy", profile.id);
        let mut id = base_id.clone();
        let mut suffix = 2;
        while self.ssh_profiles.iter().any(|existing| existing.id == id) {
            id = format!("{base_id}-{suffix}");
            suffix += 1;
        }
        profile.id = id;
        profile.label = format!("{} Copy", profile.label);
        profile.use_ssh_config = false;
        self.settings.ssh_profiles.push(profile);
        self.status = SharedString::from("Duplicated SSH profile");
    }

    fn move_profile(&mut self, profile_id: &str, delta: isize) {
        let Some(index) = self
            .settings
            .ssh_profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "OpenSSH-discovered profiles are ordered by SSH config and cannot be reordered here",
            );
            return;
        };
        let destination = index
            .saturating_add_signed(delta)
            .min(self.settings.ssh_profiles.len().saturating_sub(1));
        if destination != index {
            self.settings.ssh_profiles.swap(index, destination);
            self.status = SharedString::from("Reordered SSH profile");
        }
    }

    fn cycle_profile_style(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before customizing its style",
            );
            return;
        };
        const STYLES: [(Option<&str>, Option<[u8; 3]>); 4] = [
            (None, None),
            (Some("●"), Some([59, 130, 246])),
            (Some("◆"), Some([16, 185, 129])),
            (Some("▲"), Some([245, 158, 11])),
        ];
        let current = STYLES
            .iter()
            .position(|(icon, color)| profile.icon.as_deref() == *icon && profile.color == *color)
            .unwrap_or(0);
        let (icon, color) = STYLES[(current + 1) % STYLES.len()];
        profile.icon = icon.map(str::to_string);
        profile.color = color;
        self.status = SharedString::from("Updated SSH profile style");
    }

    fn toggle_profile_notifications(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing notification policy",
            );
            return;
        };
        profile.notifications = !profile.notifications;
        self.status = SharedString::from(if profile.notifications {
            "Enabled terminal notifications for SSH profile"
        } else {
            "Disabled terminal notifications for SSH profile"
        });
    }

    fn cycle_profile_reconnect(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing reconnect policy",
            );
            return;
        };
        profile.reconnect_policy = match profile.reconnect_policy {
            ReconnectPolicy::Never => ReconnectPolicy::OnFailure,
            ReconnectPolicy::OnFailure => ReconnectPolicy::Always,
            ReconnectPolicy::Always => ReconnectPolicy::Never,
        };
        self.status = SharedString::from(format!(
            "Reconnect policy: {:?} ({} attempts, {} ms base delay)",
            profile.reconnect_policy, profile.reconnect_max_attempts, profile.reconnect_delay_ms
        ));
    }

    fn cycle_profile_keepalive(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing keepalive",
            );
            return;
        };
        profile.keepalive_seconds = match profile.keepalive_seconds {
            0 => 30,
            1..=30 => 60,
            _ => 0,
        };
        self.status = SharedString::from(if profile.keepalive_seconds == 0 {
            "SSH keepalive disabled".to_string()
        } else {
            format!("SSH keepalive: {} seconds", profile.keepalive_seconds)
        });
    }

    fn toggle_profile_startup(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing startup behavior",
            );
            return;
        };
        profile.connect_on_startup = !profile.connect_on_startup;
        self.status = SharedString::from(if profile.connect_on_startup {
            "SSH profile will connect in a new tab on clean startup"
        } else {
            "SSH profile will remain manual on startup"
        });
    }

    fn persist_settings(&mut self) {
        match settings_path().and_then(|path| self.settings.write(&path)) {
            Ok(()) => {
                self.settings_error = None;
                self.settings_modified = settings_path()
                    .ok()
                    .and_then(|path| path.metadata().ok())
                    .and_then(|metadata| metadata.modified().ok());
                if self.status.is_empty() {
                    self.status = SharedString::from("Saved settings");
                }
            }
            Err(error) => {
                self.settings_error =
                    Some(SharedString::from(format!("Unsaved settings: {error}")));
                self.status = SharedString::from(format!("Settings save failed: {error}"));
                self.log_diagnostic(
                    DiagnosticLevel::Error,
                    "settings",
                    &format!("Settings save failed: {error}"),
                );
            }
        }
    }

    fn reload_settings_if_changed(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .settings_error
            .as_ref()
            .is_some_and(|error| error.starts_with("Unsaved settings:"))
        {
            return false;
        }
        if Instant::now() < self.settings_check_deadline {
            return false;
        }
        self.settings_check_deadline = Instant::now() + Duration::from_secs(1);
        let Ok(path) = settings_path() else {
            return false;
        };
        let modified = path
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        if modified.is_none() || modified == self.settings_modified {
            return false;
        }
        self.settings_modified = modified;
        match AppSettings::load_or_create(&path) {
            Ok(settings) if settings != self.settings => {
                let requires_new_session = settings.default_profile
                    != self.settings.default_profile
                    || settings.ssh_profiles != self.settings.ssh_profiles
                    || settings.ambiguous_width != self.settings.ambiguous_width
                    || settings.scrollback_lines != self.settings.scrollback_lines;
                let keymap_changed = settings.keymap != self.settings.keymap
                    || settings.keymap_macos != self.settings.keymap_macos
                    || settings.keymap_linux != self.settings.keymap_linux
                    || settings.keymap_windows != self.settings.keymap_windows;
                self.terminal_font_size = settings.terminal_font_size;
                self.navigator_visible = settings.navigator_visible;
                self.navigator_width = settings.navigator_width;
                let crash_reports_changed =
                    settings.crash_reports_enabled != self.settings.crash_reports_enabled;
                let logging_changed = settings.debug_logging != self.settings.debug_logging
                    || settings.performance_tracing_enabled
                        != self.settings.performance_tracing_enabled
                    || settings.diagnostic_log_files != self.settings.diagnostic_log_files
                    || settings.diagnostic_log_max_bytes != self.settings.diagnostic_log_max_bytes;
                self.settings = settings;
                cx.set_global(configured_theme(self.settings.theme));
                self.ssh_profiles = self.settings.merged_ssh_profiles();
                if keymap_changed {
                    apply_workspace_key_bindings(&self.settings, cx);
                }
                self.refresh_application_menus(cx);
                if logging_changed {
                    self.reconfigure_diagnostic_logger();
                }
                self.settings_error = None;
                if crash_reports_changed
                    && let Err(error) = configure_crash_reports(self.settings.crash_reports_enabled)
                {
                    self.status =
                        format!("Settings reloaded. Crash reporting is unavailable: {error}")
                            .into();
                    return true;
                }
                self.status = SharedString::from(if keymap_changed {
                    "Reloaded settings and applied key binding changes"
                } else if requires_new_session {
                    "Reloaded settings; profile and terminal limits apply to new sessions"
                } else {
                    "Reloaded settings and applied changes"
                });
                true
            }
            Ok(_) if self.settings_error.take().is_some() => {
                self.status = "Settings file is valid again".into();
                true
            }
            Ok(_) => false,
            Err(error) => {
                let message = format!("External settings edit is invalid: {error}");
                self.settings_error = Some(message.clone().into());
                self.status = SharedString::from(message.clone());
                self.log_diagnostic(DiagnosticLevel::Warning, "settings", &message);
                true
            }
        }
    }

    fn reconfigure_diagnostic_logger(&mut self) {
        self.diagnostic_logger = platform_state_directory()
            .and_then(|directory| {
                DiagnosticLogger::new(
                    &directory.join("logs"),
                    self.settings.diagnostic_log_max_bytes,
                    self.settings.diagnostic_log_files,
                    self.settings.debug_logging || self.settings.performance_tracing_enabled,
                )
            })
            .ok();
    }

    fn log_diagnostic(&mut self, level: DiagnosticLevel, category: &str, message: &str) {
        let Some(logger) = self.diagnostic_logger.as_mut() else {
            return;
        };
        if let Err(error) = logger.log(level, category, message) {
            self.diagnostic_logger = None;
            self.status = SharedString::from(format!(
                "Diagnostic logging was disabled after a write failure: {error}"
            ));
        }
    }

    fn keyboard_shortcuts_report(&self) -> String {
        WorkspaceCommand::ALL
            .into_iter()
            .filter_map(|command| {
                self.settings
                    .display_binding_for(command)
                    .map(|binding| format!("{binding}  {}", command.title()))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn command_palette_items(
    settings: &AppSettings,
    ssh_profiles: &[SshProfile],
    availability: CommandAvailability,
) -> Vec<CommandPaletteItem> {
    let mut items = WorkspaceCommand::ALL
        .into_iter()
        .map(|command| {
            let mut item = CommandPaletteItem::new(command.id(), command.title())
                .description(command.description())
                .keywords(
                    command
                        .metadata()
                        .keywords
                        .iter()
                        .copied()
                        .chain(command.id().split(['.', '_'])),
                )
                .disabled(!command_is_available(command, availability));
            if let Some(shortcut) = settings.display_binding_for(command) {
                item = item.shortcut(shortcut);
            }
            item
        })
        .collect::<Vec<_>>();
    for profile in ssh_profiles {
        items.push(
            CommandPaletteItem::new(
                format!("ssh:{}", profile.id),
                format!(
                    "{}SSH: {}",
                    profile.icon.as_deref().unwrap_or(""),
                    profile.label
                ),
            )
            .description(format!("Connect to {} with OpenSSH", profile.destination()))
            .keywords(["ssh", "remote", profile.host.as_str()]),
        );
        items.push(
            CommandPaletteItem::new(
                format!("sftp:{}", profile.id),
                format!(
                    "{}SFTP: {}",
                    profile.icon.as_deref().unwrap_or(""),
                    profile.label
                ),
            )
            .description(format!(
                "Browse {} with the native SFTP workspace",
                profile.destination()
            ))
            .keywords(["sftp", "files", "remote", profile.host.as_str()]),
        );
        items.push(
            CommandPaletteItem::new(
                format!("sftp-terminal:{}", profile.id),
                format!("SFTP Terminal: {}", profile.label),
            )
            .description("Open the interactive OpenSSH SFTP client as a terminal")
            .keywords(["sftp", "terminal", "interactive", profile.host.as_str()]),
        );
    }
    for profile in &settings.task_profiles {
        items.push(
            CommandPaletteItem::new(
                format!("task:{}", profile.id),
                format!("Task: {}", profile.label),
            )
            .description(format!(
                "Run {} with an explicit argument array{}",
                profile.executable.display(),
                if profile.confirm_before_run {
                    " after confirmation"
                } else {
                    ""
                }
            ))
            .keywords(["task", "command", "workflow", profile.id.as_str()]),
        );
    }
    let mut named_workspaces = settings.named_workspaces.iter().collect::<Vec<_>>();
    named_workspaces.sort_by_key(|workspace| std::cmp::Reverse(workspace.last_opened_ms));
    for workspace in named_workspaces {
        items.push(
            CommandPaletteItem::new(
                format!("named:{}", workspace.id),
                format!("Switch Workspace: {}", workspace.label),
            )
            .description(
                "Save the current workspace, close its processes, and restore this named workspace",
            )
            .keywords(["workspace", "switch", "recent", workspace.id.as_str()]),
        );
    }
    for template in &settings.workspace_templates {
        let profile_count = template.profiles.len().max(1);
        items.push(
            CommandPaletteItem::new(
                format!("template:{}", template.id),
                format!("Workspace: {}", template.label),
            )
            .description(format!(
                "Open {} with {} configured profile{}",
                template.project_directory.display(),
                profile_count,
                if profile_count == 1 { "" } else { "s" }
            ))
            .keywords(["workspace", "template", "project", template.id.as_str()]),
        );
    }
    for session in discover_tmux_sessions() {
        items.push(
            CommandPaletteItem::new(format!("tmux:{session}"), format!("tmux: {session}"))
                .description("Attach explicitly to an existing tmux session")
                .keywords(["tmux", "attach", "session"]),
        );
    }
    items
}

fn command_is_available(command: WorkspaceCommand, state: CommandAvailability) -> bool {
    match command.availability() {
        AvailabilityRequirement::Always => true,
        AvailabilityRequirement::Pane => state.has_pane,
        AvailabilityRequirement::Session => state.has_session,
        AvailabilityRequirement::Selection => state.has_selection,
        AvailabilityRequirement::Link => state.has_link,
        AvailabilityRequirement::MultiplePanes => state.has_multiple_panes,
        AvailabilityRequirement::PreviousTab => state.tab_index > 0,
        AvailabilityRequirement::NextTab => state.tab_index + 1 < state.tab_count,
        AvailabilityRequirement::MultipleTabs => state.tab_count > 1,
        AvailabilityRequirement::SearchResults => state.has_search_results,
        AvailabilityRequirement::ClosedTab => state.has_closed_tab,
        AvailabilityRequirement::Persistence => state.can_persist,
        AvailabilityRequirement::SavedWorkspace => state.can_persist && state.has_saved_workspace,
    }
}

fn visible_search_matches(
    model: &TerminalModel,
    matches: &[TerminalSearchMatch],
    active: usize,
) -> (Vec<TerminalSearchMatch>, Option<usize>) {
    let end = model
        .history_len()
        .saturating_sub(model.viewport_offset().min(model.scrollback().len()));
    let start = end.saturating_sub(model.rows());
    let first = matches.partition_point(|search_match| search_match.row < start);
    let after_last = matches.partition_point(|search_match| search_match.row < end);
    let active = (first..after_last)
        .contains(&active)
        .then(|| active - first);
    (matches[first..after_last].to_vec(), active)
}

fn accessible_terminal_text(model: &TerminalModel) -> String {
    let lines = if model.viewport_offset() > 0 {
        model
            .viewport_lines()
            .into_iter()
            .map(|line| (line.text(), line.is_wrapped()))
            .collect::<Vec<_>>()
    } else {
        model
            .lines()
            .iter()
            .map(|line| (line.text(), line.is_wrapped()))
            .collect::<Vec<_>>()
    };
    let mut text = String::new();
    for (index, (line, wrapped)) in lines.iter().enumerate() {
        text.push_str(line);
        if !wrapped && index + 1 < lines.len() {
            text.push('\n');
        }
        if text.len() >= 16_384 {
            let mut end = 16_384;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            break;
        }
    }
    text
}

#[allow(clippy::too_many_arguments)]
fn render_compact_dock_node(
    node: &DockNode,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    resize_router: SplitResizeRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    render_compact_dock_node_at_path(
        node,
        workspace_drag_id,
        window_id,
        panes,
        pane_routers,
        command_router,
        resize_router,
        font_size,
        blink_visible,
        active_pane_id,
        context_menu_router,
        theme,
        Vec::new(),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_compact_dock_node_at_path(
    node: &DockNode,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    resize_router: SplitResizeRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
    path: Vec<bool>,
) -> AnyElement {
    match node {
        DockNode::Tabs(tabs) => render_compact_tab_stack(
            tabs,
            workspace_drag_id,
            window_id,
            panes,
            pane_routers,
            command_router,
            font_size,
            blink_visible,
            active_pane_id,
            context_menu_router,
            theme,
        ),
        DockNode::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let bounds = Rc::new(Cell::new(None::<Bounds<gpui::Pixels>>));
            let bounds_sink = bounds.clone();
            let bounds_canvas = canvas(
                move |value, _, _| bounds_sink.set(Some(value)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();
            let first_share = f32::from(*ratio) / 1000.0;
            let second_share = 1.0 - first_share;
            let mut first_path = path.clone();
            first_path.push(false);
            let mut second_path = path.clone();
            second_path.push(true);
            let first_element = render_compact_dock_node_at_path(
                first,
                workspace_drag_id,
                window_id,
                panes,
                pane_routers.clone(),
                command_router.clone(),
                resize_router.clone(),
                font_size,
                blink_visible,
                active_pane_id,
                context_menu_router.clone(),
                theme,
                first_path,
            );
            let second_element = render_compact_dock_node_at_path(
                second,
                workspace_drag_id,
                window_id,
                panes,
                pane_routers,
                command_router,
                resize_router.clone(),
                font_size,
                blink_visible,
                active_pane_id,
                context_menu_router,
                theme,
                second_path,
            );
            let handle_split_id = id.clone();
            let handle_stack_id = edge_stack_id(first, false);
            let handle_bounds = bounds;
            let handle_axis = *axis;
            let handle = div()
                .id(format!("terminal-split-handle-{handle_split_id}"))
                .tab_index(0)
                .accessibility(
                    AccessibilityProps::new(Role::Slider)
                        .label("Terminal pane splitter")
                        .description("Use the pane resize keyboard shortcuts for precise resizing")
                        .numeric_value(f64::from(*ratio))
                        .numeric_range(10.0, 990.0),
                )
                .focus_visible({
                    let ring = theme.ring();
                    move |style| style.bg(ring)
                })
                .flex_shrink_0()
                .bg(theme.border())
                .hover(|style: gpui::StyleRefinement| style.bg(theme.primary().opacity(0.65)))
                .on_mouse_down(MouseButton::Left, |_, _, _| {})
                .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                    if !event.dragging() {
                        return;
                    }
                    let Some(bounds) = handle_bounds.get() else {
                        return;
                    };
                    let ratio = match handle_axis {
                        DockAxis::Horizontal => {
                            let width = f32::from(bounds.size.width).max(1.0);
                            (f32::from(event.position.x - bounds.origin.x) / width * 1000.0) as u16
                        }
                        DockAxis::Vertical => {
                            let height = f32::from(bounds.size.height).max(1.0);
                            (f32::from(event.position.y - bounds.origin.y) / height * 1000.0) as u16
                        }
                    }
                    .clamp(10, 990);
                    resize_router(
                        &SplitResize {
                            split_id: handle_split_id.clone(),
                            stack_id: handle_stack_id.clone(),
                            axis: handle_axis,
                            ratio,
                        },
                        window,
                        cx,
                    );
                });
            let (first_container, handle, second_container, root) = match axis {
                DockAxis::Horizontal => (
                    div().flex_basis(relative(first_share)).h_full(),
                    handle.w(px(5.0)).h_full().cursor_col_resize(),
                    div().flex_basis(relative(second_share)).h_full(),
                    div().flex_row(),
                ),
                DockAxis::Vertical => (
                    div().flex_basis(relative(first_share)).w_full(),
                    handle.h(px(5.0)).w_full().cursor_row_resize(),
                    div().flex_basis(relative(second_share)).w_full(),
                    div().flex_col(),
                ),
            };
            root.relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .child(bounds_canvas)
                .child(
                    first_container
                        .flex_shrink_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(first_element),
                )
                .child(handle)
                .child(
                    second_container
                        .flex_shrink_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(second_element),
                )
                .into_any_element()
        }
    }
}

fn resize_layout_at_path(layout: &mut DockLayout, path: &[bool], ratio: u16) -> bool {
    fn resize(node: &mut DockNode, path: &[bool], ratio: u16) -> bool {
        let DockNode::Split {
            ratio: current,
            first,
            second,
            ..
        } = node
        else {
            return false;
        };
        if path.is_empty() {
            *current = ratio.clamp(10, 990);
            return true;
        }
        if path[0] {
            resize(second, &path[1..], ratio)
        } else {
            resize(first, &path[1..], ratio)
        }
    }

    let mut root = layout.root().clone();
    if !resize(&mut root, path, ratio) {
        return false;
    }
    let focused = layout.focused_stack_id().cloned();
    *layout = DockLayout::new(root);
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(layout.root(), &stack_id)
    {
        let _ = layout.select_tab(&stack_id, &tab_id);
    }
    true
}

fn node_contains_stack(node: &DockNode, stack_id: &str) -> bool {
    match node {
        DockNode::Split { first, second, .. } => {
            node_contains_stack(first, stack_id) || node_contains_stack(second, stack_id)
        }
        DockNode::Tabs(tabs) => tabs.id().as_ref() == stack_id,
    }
}

fn edge_stack_id(node: &DockNode, trailing: bool) -> SharedString {
    match node {
        DockNode::Split { first, second, .. } => {
            edge_stack_id(if trailing { second } else { first }, trailing)
        }
        DockNode::Tabs(tabs) => tabs.id().clone(),
    }
}

fn directional_stack_neighbor(
    node: &DockNode,
    stack_id: &str,
    target_axis: DockAxis,
    toward_second: bool,
) -> Option<SharedString> {
    let DockNode::Split {
        axis,
        first,
        second,
        ..
    } = node
    else {
        return None;
    };
    if node_contains_stack(first, stack_id) {
        directional_stack_neighbor(first, stack_id, target_axis, toward_second).or_else(|| {
            (*axis == target_axis && toward_second).then(|| edge_stack_id(second, false))
        })
    } else if node_contains_stack(second, stack_id) {
        directional_stack_neighbor(second, stack_id, target_axis, toward_second).or_else(|| {
            (*axis == target_axis && !toward_second).then(|| edge_stack_id(first, true))
        })
    } else {
        None
    }
}

fn nearest_split_for_stack(
    node: &DockNode,
    stack_id: &str,
    target_axis: DockAxis,
    path: Vec<bool>,
) -> Option<(Vec<bool>, u16)> {
    let DockNode::Split {
        axis,
        ratio,
        first,
        second,
        ..
    } = node
    else {
        return None;
    };
    let (child, second_child) = if node_contains_stack(first, stack_id) {
        (first.as_ref(), false)
    } else if node_contains_stack(second, stack_id) {
        (second.as_ref(), true)
    } else {
        return None;
    };
    let mut child_path = path.clone();
    child_path.push(second_child);
    nearest_split_for_stack(child, stack_id, target_axis, child_path)
        .or_else(|| (*axis == target_axis).then_some((path, *ratio)))
}

fn balance_layout_splits(layout: &mut DockLayout) -> bool {
    fn balance(node: DockNode, changed: &mut bool) -> DockNode {
        match node {
            DockNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                *changed |= ratio != 500;
                DockNode::Split {
                    id,
                    axis,
                    ratio: 500,
                    first: Box::new(balance(*first, changed)),
                    second: Box::new(balance(*second, changed)),
                }
            }
            tabs @ DockNode::Tabs(_) => tabs,
        }
    }

    let mut changed = false;
    let focused = layout.focused_stack_id().cloned();
    let mut balanced = DockLayout::new(balance(layout.root().clone(), &mut changed));
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(balanced.root(), &stack_id)
    {
        let _ = balanced.select_tab(&stack_id, &tab_id);
    }
    if changed {
        *layout = balanced;
    }
    changed
}

fn normalize_legacy_split_ratios(layout: DockLayout) -> DockLayout {
    fn normalize(node: DockNode) -> DockNode {
        match node {
            DockNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => DockNode::Split {
                axis,
                ratio: if id.is_empty() && matches!(ratio, 320 | 680) {
                    500
                } else {
                    ratio
                },
                id,
                first: Box::new(normalize(*first)),
                second: Box::new(normalize(*second)),
            },
            tabs @ DockNode::Tabs(_) => tabs,
        }
    }

    let focused = layout.focused_stack_id().cloned();
    let mut normalized = DockLayout::new(normalize(layout.root().clone()));
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(normalized.root(), &stack_id)
    {
        let _ = normalized.select_tab(&stack_id, &tab_id);
    }
    normalized
}

#[derive(gpui::IntoElement)]
struct TabStrip {
    strip: gpui::Stateful<gpui::Div>,
    active: usize,
    tab_id: SharedString,
}

impl gpui::RenderOnce for TabStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Scope scrolling to the stack. A terminal repaint must not snap back
        // while the user is scrolling through the other tabs.
        let state = window.use_state(cx, |_, _| (gpui::ScrollHandle::new(), None));
        let scroll = state.read(cx).0.clone();
        let strip = self.strip.track_scroll(&scroll);
        div()
            .on_children_prepainted(move |_, window, cx| {
                let Some(tab) = scroll.bounds_for_item(self.active) else {
                    return;
                };
                let viewport = scroll.bounds();
                let geometry = (
                    self.tab_id.clone(),
                    tab.left() - viewport.left(),
                    tab.size.width,
                    viewport.size.width,
                );
                state.update(cx, |(_, last), _| {
                    if last.as_ref() == Some(&geometry) {
                        return;
                    }
                    *last = Some(geometry);
                    let offset = scroll.offset().x;
                    if tab.left() + offset < viewport.left()
                        || tab.right() + offset > viewport.right()
                    {
                        scroll.scroll_to_item(self.active);
                        window.request_animation_frame();
                    }
                });
            })
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .child(strip)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_compact_tab_stack(
    tabs: &DockTabs,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    let active_index = tabs.active_tab_index();
    let can_close = panes.len() > 1;
    let tab_strip = tabs.tabs().iter().enumerate().fold(
        div()
            .id(format!("compact-tab-strip-{}", tabs.id()))
            .bg(theme.muted())
            .h(px(32.0))
            .min_w_0()
            .w_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .px_1()
            .border_b_1()
            .border_color(theme.border())
            .overflow_x_scroll(),
        |strip, (index, tab)| {
            let selected = index == active_index;
            let globally_active = tab.id() == active_pane_id;
            let pane = panes.iter().find(|pane| pane.id == *tab.id());
            let display_title = pane.map_or_else(
                || tab.title().clone(),
                |pane| {
                    pane.profile_icon.as_ref().map_or_else(
                        || pane.title.clone(),
                        |icon| SharedString::from(format!("{icon} {}", pane.title)),
                    )
                },
            );
            let status = pane.map(|pane| pane.status);
            let remote = pane.is_some_and(|pane| {
                pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:")
            });
            let elevated = pane.is_some_and(|pane| pane.elevated);
            let mut status_label = pane.map_or_else(
                || "unavailable".to_string(),
                |pane| pane_status_label(&pane.lifecycle, pane.status),
            );
            if pane.is_some_and(|pane| pane.visual_attention) {
                status_label.push_str(", bell attention");
            }
            if tab.is_pinned() {
                status_label.push_str(", pinned");
            }
            let stack_id = tabs.id().clone();
            let tab_id = tab.id().clone();
            let select = DockTabSelection::new(stack_id.clone(), tab_id.clone());
            let select_router = command_router.clone();
            let drag_payload = WorkspaceDockDrag {
                source_workspace: workspace_drag_id,
                dock: DockDragPayload {
                    source_dock_id: Some(SharedString::from(format!(
                        "muxt-workspace-{workspace_drag_id}"
                    ))),
                    source_window_id: Some(window_id),
                    stack_id: stack_id.clone(),
                    tab_id: tab_id.clone(),
                },
            };
            let mut chip = div()
                .id(format!("compact-tab-{}-{}", tabs.id(), tab.id()))
                .h(px(31.0))
                .max_w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .pl(px(10.0))
                .pr(if can_close && !tab.is_pinned() {
                    px(2.0)
                } else {
                    px(10.0)
                })
                .text_color(if selected {
                    theme.foreground()
                } else {
                    theme.muted_foreground()
                })
                .when(selected, |chip| chip.font_weight(gpui::FontWeight::MEDIUM))
                .when(!selected, |chip| {
                    chip.hover(|style| {
                        style
                            .bg(theme.secondary().opacity(0.4))
                            .text_color(theme.foreground())
                    })
                })
                .bg(if selected {
                    theme.background()
                } else {
                    theme.muted()
                })
                .border_b_2()
                .border_color(if globally_active {
                    pane.and_then(|pane| pane.profile_color).map_or_else(
                        || theme.primary(),
                        |[red, green, blue]| {
                            rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
                                .into()
                        },
                    )
                } else {
                    theme.border().opacity(0.0)
                })
                .cursor_pointer()
                .accessibility(
                    AccessibilityProps::new(Role::Tab)
                        .label(format!(
                            "{}, {status_label}{}{}",
                            display_title,
                            if remote { ", remote" } else { "" },
                            if elevated { ", elevated" } else { "" },
                        ))
                        .selected(selected),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(180.0))
                        .truncate()
                        .text_ellipsis_middle()
                        .child(display_title.clone()),
                )
                .when(tab.is_pinned(), |chip| {
                    chip.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .text_color(theme.muted_foreground())
                            .child("Pinned"),
                    )
                })
                .on_click(move |_, window, cx| {
                    select_router(&DockCommand::SelectTab(select.clone()), window, cx);
                })
                .on_drag(drag_payload, |payload, _, _, cx| {
                    cx.new(|_| payload.clone())
                });
            if remote {
                chip = chip.child(
                    div()
                        .text_color(theme.accent())
                        .text_size(px(10.0))
                        .child("↗"),
                );
            }
            if elevated {
                chip = chip.child(
                    div()
                        .text_color(theme.warning())
                        .text_size(px(10.0))
                        .child("#"),
                );
            }
            if let Some(status) = status {
                let (indicator, color) = if !status.is_running() {
                    ("●", theme.danger())
                } else if status.busy {
                    ("●", theme.warning())
                } else if status.dirty {
                    ("●", theme.primary())
                } else {
                    ("", theme.success())
                };
                if !indicator.is_empty() {
                    chip = chip.child(div().text_color(color).text_size(px(10.0)).child(indicator));
                }
            }
            if pane.is_some_and(|pane| pane.visual_attention) {
                chip = chip.child(
                    div()
                        .text_color(theme.warning())
                        .text_size(px(11.0))
                        .child("◉"),
                );
            }
            if can_close && !tab.is_pinned() {
                let close_router = command_router.clone();
                let close = DockTabSelection::new(stack_id, tab_id);
                chip = chip.child(
                    div()
                        .id(format!("compact-tab-close-{}-{}", tabs.id(), tab.id()))
                        .debug_selector({
                            let stack_id = tabs.id().clone();
                            let tab_id = tab.id().clone();
                            move || format!("compact-tab-close-{stack_id}-{tab_id}")
                        })
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex_shrink_0()
                        .rounded(px(theme.radius.md))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if selected {
                            theme.foreground()
                        } else {
                            theme.muted_foreground()
                        })
                        .cursor_pointer()
                        .accessibility(
                            AccessibilityProps::new(Role::Button)
                                .label(format!("Close {display_title}")),
                        )
                        .hover(|style: gpui::StyleRefinement| {
                            style.bg(theme.secondary()).text_color(theme.foreground())
                        })
                        .child(
                            guic::icons::Icon::new(guic::icons::IconName::X)
                                .size(12.0)
                                .decorative(true),
                        )
                        .on_click(move |_, window, cx| {
                            close_router(&DockCommand::CloseTab(close.clone()), window, cx);
                            cx.stop_propagation();
                        }),
                );
            }
            let router = context_menu_router.clone();
            let selection = DockTabSelection::new(tabs.id().clone(), tab.id().clone());
            strip.child(
                chip.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    router(
                        &WorkspaceContextMenuEvent::Open {
                            target: WorkspaceContextTarget::Tab(selection.clone()),
                            anchor: event.position,
                        },
                        window,
                        cx,
                    );
                }),
            )
        },
    );
    let body = tabs.active().map_or_else(
        || div().size_full().into_any_element(),
        |tab| {
            render_terminal_body(
                tab.id(),
                panes,
                pane_routers,
                font_size,
                blink_visible,
                context_menu_router,
            )
        },
    );
    let group = SharedString::from(format!("compact-dock-drop-group-{}", tabs.id()));
    let mut stack = div()
        .id(format!("compact-dock-stack-{}", tabs.id()))
        .group(group.clone())
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(TabStrip {
            strip: tab_strip,
            active: active_index,
            tab_id: tabs
                .active()
                .map(|tab| tab.id().clone())
                .unwrap_or_default(),
        })
        .child(div().flex_1().min_h_0().child(body));
    for zone in [
        DockDropZone::Center,
        DockDropZone::Left,
        DockDropZone::Right,
        DockDropZone::Top,
        DockDropZone::Bottom,
    ] {
        stack = stack.child(render_compact_drop_zone(
            tabs.id().clone(),
            zone,
            group.clone(),
            theme,
        ));
    }
    stack.into_any_element()
}

fn render_compact_drop_zone(
    stack_id: SharedString,
    zone: DockDropZone,
    group: SharedString,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    let zone_name = match zone {
        DockDropZone::Center => "center",
        DockDropZone::Left => "left",
        DockDropZone::Right => "right",
        DockDropZone::Top => "top",
        DockDropZone::Bottom => "bottom",
    };
    let mut target = div()
        .id(format!("compact-dock-drop-{stack_id}-{zone_name}"))
        .invisible()
        .absolute()
        .border_1()
        .border_color(theme.primary())
        .bg(theme.primary().opacity(0.16))
        .group_drag_over::<WorkspaceDockDrag>(group, |style| style.visible())
        .on_drop(move |payload: &WorkspaceDockDrag, window, cx| {
            window.dispatch_action(
                Box::new(DropWorkspaceTab {
                    payload: payload.clone(),
                    target: DockDropTarget {
                        stack_id: stack_id.clone(),
                        zone,
                        new_stack_id: format!("{}-{}-{zone_name}", stack_id, payload.dock.tab_id)
                            .into(),
                    },
                }),
                cx,
            );
        });
    target = match zone {
        DockDropZone::Center => target
            .left(relative(0.25))
            .right(relative(0.25))
            .top(relative(0.25))
            .bottom(relative(0.25)),
        DockDropZone::Left => target.left_0().top_0().bottom_0().w(relative(0.25)),
        DockDropZone::Right => target.right_0().top_0().bottom_0().w(relative(0.25)),
        DockDropZone::Top => target.top_0().left_0().right_0().h(relative(0.25)),
        DockDropZone::Bottom => target.bottom_0().left_0().right_0().h(relative(0.25)),
    };
    target.into_any_element()
}

fn render_terminal_body(
    pane_id: &SharedString,
    panes: &[PaneRenderState],
    routers: PaneEventRouters,
    font_size: u16,
    blink_visible: bool,
    context_menu_router: ContextMenuRouter,
) -> AnyElement {
    let Some(pane) = panes.iter().find(|pane| pane.id == *pane_id) else {
        return Label::new("Missing terminal pane")
            .muted(true)
            .into_any_element();
    };
    let input_id = pane.id.clone();
    let selection_id = pane.id.clone();
    let scroll_id = pane.id.clone();
    let resize_id = pane.id.clone();
    let link_id = pane.id.clone();
    let link_hover_id = pane.id.clone();
    let link_router = routers.link;
    let link_hover_router = routers.link_hover;
    let input_router = routers.input;
    let selection_router = routers.selection;
    let scroll_router = routers.scroll;
    let resize_router = routers.resize;
    let terminal = div()
        .id(format!("terminal-pane-{pane_id}"))
        .debug_selector({
            let pane_id = pane_id.clone();
            move || format!("terminal-pane-{pane_id}")
        })
        .accessibility(
            AccessibilityProps::new(Role::TabPanel)
                .label(format!(
                    "{}, {}",
                    pane.title,
                    pane_status_label(&pane.lifecycle, pane.status)
                ))
                .description(pane.accessible_text.clone())
                .selected(pane.id == *pane_id),
        )
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .child(
            Terminal::from_shared(format!("workspace-terminal-{pane_id}"), pane.model.clone())
                .focusable(pane.focus.clone())
                .input_state(pane.input_state.clone())
                .options(
                    TerminalOptions::default()
                        .clipboard_shortcuts(false)
                        .visible_scrollback(0)
                        .font_size(font_size)
                        .font_weight(pane.font_weight)
                        .line_height_percent(pane.line_height_percent)
                        .ligatures(pane.ligatures)
                        .cursor_style(pane.cursor_style)
                        .blink_visible(blink_visible)
                        .ansi_palette(pane.ansi_palette)
                        .link_activation_modifier(pane.link_activation_modifier)
                        .measured_font()
                        .font_family(pane.font_family.clone()),
                )
                .on_input(move |bytes, window, cx| {
                    input_router(
                        &PaneInput {
                            pane_id: input_id.clone(),
                            bytes: bytes.to_vec(),
                        },
                        window,
                        cx,
                    );
                })
                .on_selection(move |selection, window, cx| {
                    selection_router(
                        &PaneSelection {
                            pane_id: selection_id.clone(),
                            selection: *selection,
                        },
                        window,
                        cx,
                    );
                })
                .on_viewport_scroll(move |delta, window, cx| {
                    scroll_router(
                        &PaneScroll {
                            pane_id: scroll_id.clone(),
                            delta: *delta,
                        },
                        window,
                        cx,
                    );
                })
                .on_resize(move |size, window, cx| {
                    resize_router(
                        &PaneResize {
                            pane_id: resize_id.clone(),
                            size: *size,
                        },
                        window,
                        cx,
                    );
                })
                .on_link(move |uri, window, cx| {
                    link_router(
                        &PaneLink {
                            pane_id: link_id.clone(),
                            uri: uri.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .hovered_link(pane.hovered_link.clone())
                .search_matches(pane.search_matches.clone(), pane.active_search_match)
                .on_link_hover(move |uri, window, cx| {
                    link_hover_router(
                        &PaneLinkHover {
                            pane_id: link_hover_id.clone(),
                            uri: uri.clone(),
                        },
                        window,
                        cx,
                    );
                }),
        );
    let request_pane = pane_id.clone();
    terminal
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            context_menu_router(
                &WorkspaceContextMenuEvent::Open {
                    target: WorkspaceContextTarget::Terminal(request_pane.clone()),
                    anchor: event.position,
                },
                window,
                cx,
            );
        })
        .into_any_element()
}

fn tab_context_menu(tabs: &DockTabs, tab_id: &str, pane_count: usize) -> Option<GuicMenu> {
    let tab_position = tabs
        .tabs()
        .iter()
        .position(|tab| tab.id().as_ref() == tab_id)?;
    let tab = &tabs.tabs()[tab_position];
    let tab_is_pinned = tab.is_pinned();
    let close_others_disabled = tabs
        .tabs()
        .iter()
        .all(|candidate| candidate.id() == tab.id() || candidate.is_pinned());
    let close_right_disabled = tabs
        .tabs()
        .iter()
        .skip(tab_position + 1)
        .all(DockTab::is_pinned);
    Some(
        GuicMenu::new(format!(
            "terminal-tab-context-{}-{}-menu",
            tabs.id(),
            tab.id()
        ))
        .items(vec![
            GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
            GuicMenuItem::new(WorkspaceCommand::RenameTab.id(), "Rename Tab…"),
            GuicMenuItem::new(
                WorkspaceCommand::TogglePinTab.id(),
                if tab_is_pinned {
                    "Unpin Tab"
                } else {
                    "Pin Tab"
                },
            ),
            GuicMenuItem::separator(),
            GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
            GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
            GuicMenuItem::new(WorkspaceCommand::MoveTabLeft.id(), "Move Left")
                .disabled(tab_position == 0),
            GuicMenuItem::new(WorkspaceCommand::MoveTabRight.id(), "Move Right")
                .disabled(tab_position + 1 >= tabs.tabs().len()),
            GuicMenuItem::new(
                WorkspaceCommand::MoveTabToPreviousPane.id(),
                "Move to Previous Pane",
            ),
            GuicMenuItem::new(
                WorkspaceCommand::MoveTabToNextPane.id(),
                "Move to Next Pane",
            ),
            GuicMenuItem::separator(),
            GuicMenuItem::new(WorkspaceCommand::ClosePane.id(), "Close Tab")
                .disabled(tab_is_pinned || pane_count <= 1)
                .danger(true),
            GuicMenuItem::new(WorkspaceCommand::CloseOtherTabs.id(), "Close Other Tabs")
                .disabled(close_others_disabled),
            GuicMenuItem::new(
                WorkspaceCommand::CloseTabsRight.id(),
                "Close Tabs to the Right",
            )
            .disabled(close_right_disabled),
            GuicMenuItem::new(WorkspaceCommand::ReopenClosedTab.id(), "Reopen Closed Tab"),
        ]),
    )
}

fn terminal_context_menu(pane: &PaneRenderState) -> GuicMenu {
    let selected_text = pane.model.borrow().selected_text();
    let has_selection = selected_text.as_ref().is_some_and(|text| !text.is_empty());
    let has_selected_link = pane.hovered_link.is_some()
        || selected_text
            .as_deref()
            .and_then(validated_http_url)
            .is_some();
    let pane_id = &pane.id;
    GuicMenu::new(format!("terminal-context-{pane_id}-menu")).items(vec![
        GuicMenuItem::new(WorkspaceCommand::Copy.id(), "Copy").disabled(!has_selection),
        GuicMenuItem::new(WorkspaceCommand::Paste.id(), "Paste"),
        GuicMenuItem::new(WorkspaceCommand::SelectAll.id(), "Select All"),
        GuicMenuItem::new(WorkspaceCommand::ClearSelection.id(), "Clear Selection"),
        GuicMenuItem::new(WorkspaceCommand::ClearTerminal.id(), "Clear Terminal"),
        GuicMenuItem::new(WorkspaceCommand::SearchSelection.id(), "Find Selection")
            .disabled(!has_selection),
        GuicMenuItem::new(WorkspaceCommand::Search.id(), "Find…"),
        GuicMenuItem::new(
            WorkspaceCommand::ScrollToBottom.id(),
            "Jump to Latest Output",
        ),
        GuicMenuItem::separator(),
        GuicMenuItem::new(
            WorkspaceCommand::OpenSelectedLink.id(),
            "Open Selected Link",
        )
        .disabled(!has_selected_link),
        GuicMenuItem::new(
            WorkspaceCommand::CopySelectedLink.id(),
            "Copy Selected Link",
        )
        .disabled(!has_selected_link),
        GuicMenuItem::separator(),
        GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
        GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
        GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
        GuicMenuItem::new(WorkspaceCommand::ClosePane.id(), "Close Tab").danger(true),
    ])
}

#[derive(gpui::IntoElement)]
struct ScrollableMenu(GuicMenu);

impl gpui::RenderOnce for ScrollableMenu {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let viewport = window.viewport_size();
        let inset = window.client_inset().unwrap_or_default() * 2.0 + px(16.0);
        div()
            .id("menu-scroll")
            .debug_selector(|| "menu-scroll".into())
            .max_h((viewport.height - inset).max(px(1.0)))
            .max_w((viewport.width - inset).max(px(1.0)))
            .overflow_y_scroll()
            .occlude()
            .child(self.0)
    }
}

fn anchored_context_menu(anchor: Point<Pixels>, menu: GuicMenu) -> impl IntoElement {
    gpui::anchored()
        .position(anchor)
        .child(ScrollableMenu(menu))
}

fn render_workspace_context_menu(
    anchor: Point<Pixels>,
    menu: GuicMenu,
    router: ContextMenuRouter,
    focus: FocusHandle,
) -> AnyElement {
    let close_router = router.clone();
    let activate_router = router.clone();
    let menu = menu
        .min_width(180.0)
        .focusable(focus)
        .on_activate(move |command_id, window, cx| {
            activate_router(&WorkspaceContextMenuEvent::Close, window, cx);
            window.dispatch_action(
                Box::new(InvokeCommand {
                    command: command_id.to_string(),
                }),
                cx,
            );
        })
        .on_close(move |window, cx| {
            close_router(&WorkspaceContextMenuEvent::Close, window, cx);
        });
    // Keep the menu above every pane and prevent menu clicks from changing
    // the terminal selection before a command (such as Copy) is dispatched.
    guic::core::overlay_portal(
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                move |_, window, cx| {
                    router(&WorkspaceContextMenuEvent::Close, window, cx);
                    cx.stop_propagation();
                },
            ))
            .child(anchored_context_menu(anchor, menu)),
        guic::core::OverlayPriority::MODAL,
    )
}

fn needs_client_titlebar(decorations: gpui::Decorations, fullscreen: bool) -> bool {
    cfg!(target_os = "linux")
        && !fullscreen
        && matches!(decorations, gpui::Decorations::Client { .. })
}

fn install_window_close_handler(
    app: &Entity<TerminalWorkspace>,
    window: &mut Window,
    cx: &mut App,
) {
    app.update(cx, |this, cx| {
        this.window_snapshot = Some(window_snapshot(window));
        cx.observe_window_bounds(window, |this, window, _| {
            this.window_snapshot = Some(window_snapshot(window));
            this.mark_structure_changed();
        })
        .detach();
    });
    cx.default_global::<WorkspaceRegistry>()
        .0
        .retain(|entry| entry.upgrade().is_some());
    cx.default_global::<WorkspaceRegistry>()
        .0
        .push(app.downgrade());
    let app = app.downgrade();
    window.on_window_should_close(cx, move |_, cx| {
        app.update(cx, |this, cx| {
            this.pending_confirmation =
                Some(PendingConfirmation::Command(WorkspaceCommand::CloseWindow));
            cx.notify();
        })
        .is_err()
    });
}

fn pane_lifecycle_snapshot(status: TerminalTabStatus) -> TerminalPaneLifecycleSnapshot {
    match status.lifecycle {
        TerminalProcessStatus::Running => TerminalPaneLifecycleSnapshot::Running,
        TerminalProcessStatus::Exited(exit) => {
            TerminalPaneLifecycleSnapshot::Exited { code: exit.code }
        }
    }
}

fn pane_snapshot(pane: &TerminalPane) -> TerminalPaneSnapshot {
    TerminalPaneSnapshot {
        id: pane.id.to_string(),
        title: pane.title.to_string(),
        custom_title: pane.custom_title,
        shell: pane.shell.to_string(),
        working_directory: pane.working_directory.clone(),
        columns: pane.model.borrow().columns(),
        rows: pane.model.borrow().rows(),
        lifecycle: pane_lifecycle_snapshot(pane.status),
        dirty: pane.status.dirty,
        busy: pane.status.busy,
    }
}

fn valid_stack_id(layout: &DockLayout, stack_id: &str) -> Option<SharedString> {
    layout
        .stack_ids()
        .into_iter()
        .find(|id| id.as_ref() == stack_id)
}

fn next_number_after_prefix(panes: &[TerminalPane], prefix: &str) -> usize {
    panes
        .iter()
        .filter_map(|pane| pane.id.as_ref().strip_prefix(prefix)?.parse::<usize>().ok())
        .max()
        .map_or(1, |number| number + 1)
}

fn next_stack_number(layout: &DockLayout) -> usize {
    layout
        .stack_ids()
        .iter()
        .filter_map(|id| id.as_ref().strip_prefix("split-")?.parse::<usize>().ok())
        .max()
        .map_or(2, |number| number + 1)
}

fn spawn_shell(
    shell: &str,
    columns: usize,
    rows: usize,
    working_directory: Option<&PathBuf>,
    services: PaneServices<'_>,
) -> anyhow::Result<LocalPtySession> {
    let notify = pty_notifier(services.output_events);
    if let Some(profile_id) = shell.strip_prefix("ssh:") {
        let profile = services
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("SSH profile `{profile_id}` no longer exists"))?;
        ensure_local_forward_ports_available(profile)?;
        let program = find_executable("ssh")
            .ok_or_else(|| anyhow::anyhow!("OpenSSH `ssh` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            profile.command_args(),
            columns,
            rows,
            notify,
        )
    } else if let Some(profile_id) = shell.strip_prefix("sftp:") {
        let profile = services
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("SSH profile `{profile_id}` no longer exists"))?;
        let program = find_executable("sftp")
            .ok_or_else(|| anyhow::anyhow!("OpenSSH `sftp` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            profile.sftp_command_args(),
            columns,
            rows,
            notify,
        )
    } else if let Some(session_name) = shell.strip_prefix("tmux:") {
        anyhow::ensure!(
            valid_tmux_session_name(session_name),
            "invalid tmux session name"
        );
        let program = find_executable("tmux")
            .ok_or_else(|| anyhow::anyhow!("`tmux` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            ["attach-session", "-t", session_name],
            columns,
            rows,
            notify,
        )
    } else if let Some(profile_id) = shell.strip_prefix("task:") {
        let profile = services
            .task_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("task profile `{profile_id}` no longer exists"))?;
        let cwd = profile
            .working_directory
            .clone()
            .or_else(|| working_directory.cloned());
        LocalPtySession::spawn_task_with_notifier(
            profile.executable.clone(),
            profile.arguments.clone(),
            cwd,
            profile.environment.clone(),
            columns,
            rows,
            notify,
        )
    } else if shell == "default" {
        let profile = services
            .shell_profiles
            .iter()
            .find(|profile| profile.is_default())
            .ok_or_else(|| anyhow::anyhow!("default shell profile is unavailable"))?;
        spawn_configured_shell(profile, columns, rows, working_directory, services, notify)
    } else if let Some(profile) = services
        .shell_profiles
        .iter()
        .find(|profile| profile.id().as_ref() == shell)
    {
        spawn_configured_shell(profile, columns, rows, working_directory, services, notify)
    } else if let Some(session_name) = shell.strip_prefix("tmux-new:") {
        anyhow::ensure!(
            valid_tmux_session_name(session_name),
            "invalid tmux session name"
        );
        let program = find_executable("tmux")
            .ok_or_else(|| anyhow::anyhow!("`tmux` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            ["new-session", "-s", session_name],
            columns,
            rows,
            notify,
        )
    } else {
        // Custom commands are treated as executable paths, never shell strings.
        if let Some(working_directory) = working_directory {
            LocalPtySession::spawn_command_in_dir_with_notifier(
                shell,
                columns,
                rows,
                working_directory,
                notify,
            )
        } else {
            LocalPtySession::spawn_command_with_notifier(shell, columns, rows, notify)
        }
    }
}

fn ensure_local_forward_ports_available(profile: &SshProfile) -> anyhow::Result<()> {
    for forward in &profile.port_forwards {
        if forward.direction != PortForwardDirection::Local {
            continue;
        }
        let listener = std::net::TcpListener::bind((forward.bind_host.as_str(), forward.bind_port))
            .map_err(|error| {
                anyhow::anyhow!(
                    "local forward {}:{} is unavailable: {error}",
                    forward.bind_host,
                    forward.bind_port
                )
            })?;
        drop(listener);
    }
    Ok(())
}

fn spawn_configured_shell(
    profile: &TerminalShellProfile,
    columns: usize,
    rows: usize,
    working_directory: Option<&PathBuf>,
    services: PaneServices<'_>,
    notify: impl Fn() + Send + Sync + 'static,
) -> anyhow::Result<LocalPtySession> {
    anyhow::ensure!(
        profile.is_available(),
        "{}",
        profile
            .unavailable_message()
            .unwrap_or_else(|| "Shell profile is unavailable".to_string())
    );
    let mut arguments = services.shell_arguments.to_vec();
    if cfg!(unix) && services.login_shell && !arguments.iter().any(|argument| argument == "-l") {
        arguments.insert(0, "-l".to_string());
    }
    LocalPtySession::spawn_task_with_notifier(
        profile.command().to_path_buf(),
        arguments,
        working_directory.cloned(),
        services.shell_environment.clone(),
        columns,
        rows,
        notify,
    )
}

fn pty_notifier(output_events: &async_channel::Sender<()>) -> impl Fn() + Send + Sync + 'static {
    let output_events = output_events.clone();
    move || {
        let _ = output_events.try_send(());
    }
}

fn find_executable(name: &str) -> Option<PathBuf> {
    find_executable_in_path(name, env::var_os("PATH").as_deref())
}

fn find_executable_in_path(name: &str, search_path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let candidates = if cfg!(target_os = "windows") {
        vec![name.to_string(), format!("{name}.exe")]
    } else {
        vec![name.to_string()]
    };
    search_path
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .flat_map(|directory| {
            candidates
                .iter()
                .map(move |candidate| directory.join(candidate))
        })
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
}

fn valid_tmux_session_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && name
            .chars()
            .all(|character| !character.is_control() && !character.is_whitespace())
}

fn discover_tmux_sessions() -> Vec<String> {
    let Some(tmux) = find_executable("tmux") else {
        return Vec::new();
    };
    let mut command = std::process::Command::new(tmux);
    command.args(["list-sessions", "-F", "#{session_name}"]);
    let Some(output) = bounded_discovery_output(&mut command) else {
        return Vec::new();
    };
    let Ok(source) = String::from_utf8(output) else {
        return Vec::new();
    };
    let mut sessions = source
        .lines()
        .map(str::trim)
        .filter(|name| valid_tmux_session_name(name))
        .map(str::to_string)
        .take(256)
        .collect::<Vec<_>>();
    sessions.sort();
    sessions.dedup();
    sessions
}

fn bounded_discovery_output(command: &mut std::process::Command) -> Option<Vec<u8>> {
    use command_group::CommandGroup as _;
    use std::{io::Read as _, process::Stdio, sync::mpsc};

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut group = command.group();
    #[cfg(windows)]
    group.creation_flags(0x08000000); // CREATE_NO_WINDOW
    struct Child(command_group::GroupChild);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Child(group.spawn().ok()?);
    let output = child.0.inner().stdout.take()?;
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = output
            .take(64 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = send.send(result);
    });
    let deadline = Instant::now() + Duration::from_millis(500);
    let bytes = receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
        .ok()?;
    if bytes.len() > 64 * 1024 {
        return None;
    }
    loop {
        if let Some(status) = child.0.try_wait().ok()? {
            return status.success().then_some(bytes);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn windows_shell_label(shell: &str, profiles: &[TerminalShellProfile]) -> Option<SharedString> {
    if !cfg!(windows) {
        return None;
    }
    let command = Path::new(shell).file_name()?;
    profiles
        .iter()
        .find(|profile| {
            (shell == "default" && profile.is_default())
                || profile.id().eq_ignore_ascii_case(shell)
                || profile.command().as_os_str().eq_ignore_ascii_case(command)
        })
        .map(|profile| profile.label().clone())
}

fn terminal_title(
    shell: &str,
    index: Option<usize>,
    profiles: &[TerminalShellProfile],
) -> SharedString {
    if let Some(label) = windows_shell_label(shell, profiles) {
        return label;
    }
    if let Some(profile) = profiles.iter().find(|profile| profile.id() == shell) {
        return match index {
            None => profile.label().clone(),
            Some(number) => format!("{} {number}", profile.label()).into(),
        };
    }
    match index {
        None => "Default".into(),
        Some(index) if shell == "default" => format!("Terminal {index}").into(),
        Some(index) => format!("{shell} {index}").into(),
    }
}

fn reported_terminal_title(
    title: &SharedString,
    profiles: &[TerminalShellProfile],
) -> SharedString {
    // ConPTY can report the executable path as the initial OSC title.
    let value = title.trim_matches('"');
    if cfg!(windows) && Path::new(value).is_absolute() {
        return windows_shell_label(value, profiles).unwrap_or_else(|| title.clone());
    }
    title.clone()
}

fn classify_remote_output(output: &str) -> Option<(PaneLifecycle, String)> {
    let normalized = output.to_ascii_lowercase();
    if normalized.contains("remote host identification has changed")
        || normalized.contains("host key verification failed")
    {
        let message = "SSH host-key verification failed; review the terminal details".to_string();
        return Some((PaneLifecycle::Failed(message.clone().into()), message));
    }
    if normalized.contains("are you sure you want to continue connecting")
        || normalized.contains("the authenticity of host")
    {
        let message = "SSH host fingerprint confirmation requires attention".to_string();
        return Some((
            PaneLifecycle::RequiresAttention(message.clone().into()),
            message,
        ));
    }
    if normalized.contains("permission denied")
        || normalized.contains("authentication failed")
        || normalized.contains("too many authentication failures")
    {
        let message =
            "SSH authentication failed; review the terminal details and retry".to_string();
        return Some((PaneLifecycle::Failed(message.clone().into()), message));
    }
    if normalized.contains("connection closed")
        || normalized.contains("connection reset")
        || normalized.contains("connection timed out")
        || normalized.contains("connection refused")
    {
        let message =
            "Remote connection disconnected; use Restart to reconnect explicitly".to_string();
        return Some((PaneLifecycle::Disconnected, message));
    }
    None
}

fn reconnect_delay_for(
    shell: &str,
    exit_code: i32,
    attempts: u8,
    profiles: &[SshProfile],
) -> Option<Duration> {
    let profile_id = shell
        .strip_prefix("ssh:")
        .or_else(|| shell.strip_prefix("sftp:"))?;
    let profile = profiles.iter().find(|profile| profile.id == profile_id)?;
    let enabled = match profile.reconnect_policy {
        ReconnectPolicy::Never => false,
        ReconnectPolicy::OnFailure => exit_code != 0,
        ReconnectPolicy::Always => true,
    };
    (enabled && attempts < profile.reconnect_max_attempts).then(|| {
        Duration::from_millis(
            profile
                .reconnect_delay_ms
                .saturating_mul(u64::from(attempts) + 1)
                .min(60_000),
        )
    })
}

fn pane_status_label(lifecycle: &PaneLifecycle, status: TerminalTabStatus) -> String {
    let lifecycle = match lifecycle {
        PaneLifecycle::Starting => "starting".to_string(),
        PaneLifecycle::Running => "running".to_string(),
        PaneLifecycle::Idle => "idle".to_string(),
        PaneLifecycle::Busy => "busy".to_string(),
        PaneLifecycle::Disconnected => "disconnected".to_string(),
        PaneLifecycle::Reconnecting => "reconnecting".to_string(),
        PaneLifecycle::RequiresAttention(message) => {
            format!("requires attention: {message}")
        }
        PaneLifecycle::Exited(code) => format!("exited ({code})"),
        PaneLifecycle::Closing => "closing".to_string(),
        PaneLifecycle::Failed(error) => format!("failed: {error}"),
    };
    if status.dirty {
        format!("{lifecycle}, unread")
    } else {
        lifecycle
    }
}

fn close_requires_confirmation(
    confirm_running: bool,
    confirm_idle_shells: bool,
    remote: bool,
    has_session: bool,
    lifecycle: &PaneLifecycle,
) -> bool {
    if !confirm_running || !has_session {
        return false;
    }
    remote
        || confirm_idle_shells
        || !matches!(
            lifecycle,
            PaneLifecycle::Idle
                | PaneLifecycle::Disconnected
                | PaneLifecycle::Exited(_)
                | PaneLifecycle::Failed(_)
        )
}

fn pane_is_elevated(pane: &TerminalPane, ssh_profiles: &[SshProfile]) -> bool {
    let remote_profile = pane
        .shell
        .strip_prefix("ssh:")
        .or_else(|| pane.shell.strip_prefix("sftp:"));
    if let Some(profile_id) = remote_profile {
        return ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .and_then(|profile| profile.user.as_deref())
            .is_some_and(is_elevated_identity);
    }
    env::var("USER")
        .or_else(|_| env::var("USERNAME"))
        .is_ok_and(|user| is_elevated_identity(&user))
}

fn is_elevated_identity(identity: &str) -> bool {
    identity.eq_ignore_ascii_case("root") || identity.eq_ignore_ascii_case("administrator")
}

fn status_is_actionable(status: &str) -> bool {
    let message = status.to_ascii_lowercase();
    [
        "failed",
        "error",
        "not found",
        "invalid",
        "cannot",
        "could not",
        "read-only",
        "reconnecting",
        "requires attention",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

const fn on_off(value: bool) -> &'static str {
    if value { "On" } else { "Off" }
}

fn configured_theme(preference: ThemePreference) -> guic::tokens::Theme {
    let mut theme = match preference {
        ThemePreference::Dark => {
            let mut theme = guic::tokens::Theme::dark();
            // Keep large surfaces neutral; reserve blue for interactive accents.
            theme.color.background = rgb(0x1e1e1e);
            theme.color.foreground = rgb(0xd4d4d4);
            theme.color.muted = rgb(0x252525);
            theme.color.border = rgb(0x3c3c3c);
            theme.color.secondary = rgb(0x454545);
            theme.color.primary = rgb(0x3794ff);
            theme.color.ring = rgb(0x75beff);
            theme.color.accent = rgb(0x4daafc);
            theme.color.info = rgb(0x75beff);
            theme
        }
        ThemePreference::Light => guic::tokens::Theme::light(),
        ThemePreference::HighContrastDark => guic::tokens::Theme::high_contrast_dark(),
        ThemePreference::HighContrastLight => guic::tokens::Theme::high_contrast_light(),
    };
    // Keep transient surfaces at the toolbar's compact text scale. Small control
    // metrics stay unchanged, so the header retains its existing dimensions.
    theme.typography.text_md = theme.typography.text_sm;
    theme.typography.text_lg = 14.0;
    theme.spacing.x2 = 4.0;
    theme
}

fn paste_preview(title: &str, text: &str) -> String {
    // Escape controls so a clipboard cannot disguise the confirmation prompt.
    let mut preview = String::new();
    let mut characters = text.chars();
    for character in characters.by_ref().take(240) {
        if character.is_control()
            || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            preview.extend(character.escape_default());
        } else {
            preview.push(character);
        }
    }
    if characters.next().is_some() {
        preview.push('…');
    }
    let title: String = title.chars().filter(|c| !c.is_control()).take(80).collect();
    format!("Destination: {title}\n{} bytes\n\n{preview}", text.len())
}

fn paste_requires_confirmation(text: &str, confirm_multiline: bool) -> bool {
    confirm_multiline && text.contains(['\r', '\n'])
}

fn validated_http_url(selection: &str) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty()
        || candidate.len() > 2048
        || candidate.chars().any(char::is_whitespace)
        || candidate.chars().any(char::is_control)
    {
        return None;
    }
    let scheme_length = if candidate
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
    {
        7
    } else if candidate
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        8
    } else {
        return None;
    };
    let authority = candidate[scheme_length..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        if !suffix.is_empty()
            && (!suffix.starts_with(':')
                || suffix[1..].is_empty()
                || !suffix[1..]
                    .chars()
                    .all(|character| character.is_ascii_digit()))
        {
            return None;
        }
        host
    } else if let Some((host, port)) = authority.split_once(':') {
        if port.is_empty()
            || !port.chars().all(|character| character.is_ascii_digit())
            || host.contains(':')
        {
            return None;
        }
        host
    } else {
        authority
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-:".contains(character))
    {
        return None;
    }
    Some(candidate.to_string())
}

fn unique_remote_name(name: &str, entries: &[sftp::SftpEntry]) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|value| value.to_str());
    for suffix in 2..=10_000 {
        let candidate = extension.map_or_else(
            || format!("{stem} ({suffix})"),
            |extension| format!("{stem} ({suffix}).{extension}"),
        );
        if !entries.iter().any(|entry| entry.name == candidate) {
            return candidate;
        }
    }
    format!("{stem}-upload")
}

fn transfer_decision_label(decision: TransferDecision) -> &'static str {
    match decision {
        TransferDecision::Overwrite => "Overwrite",
        TransferDecision::Resume => "Resume",
        TransferDecision::Rename => "Keep Both",
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn assign_unique_profile_id(profile: &mut SshProfile, existing: &[SshProfile]) {
    let base = profile.id.clone();
    let mut suffix = 2;
    while existing.iter().any(|p| p.id == profile.id) {
        profile.id = format!("{base}-{suffix}");
        suffix += 1;
    }
}

fn quick_connect_profile(destination: &str) -> anyhow::Result<SshProfile> {
    let destination = destination.trim();
    anyhow::ensure!(
        !destination.is_empty() && destination.len() <= 512,
        "enter a destination up to 512 characters"
    );
    anyhow::ensure!(
        !destination.chars().any(char::is_control) && !destination.chars().any(char::is_whitespace),
        "whitespace and control characters are not allowed"
    );
    let (user, host_port) = destination
        .split_once('@')
        .map_or((None, destination), |(user, host)| (Some(user), host));
    if let Some(user) = user {
        anyhow::ensure!(
            !user.is_empty()
                && user
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character)),
            "user name contains unsupported characters"
        );
    }
    let (host, port, explicit_port) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, suffix) = bracketed
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("IPv6 addresses must close with `]`"))?;
        anyhow::ensure!(
            suffix.is_empty() || suffix.starts_with(':'),
            "unexpected text after IPv6 address"
        );
        let port = suffix
            .strip_prefix(':')
            .map(str::parse::<u16>)
            .transpose()?
            .unwrap_or(22);
        (host, port, !suffix.is_empty())
    } else if host_port.matches(':').count() == 1 {
        let (host, port) = host_port.rsplit_once(':').unwrap_or((host_port, "22"));
        (host, port.parse::<u16>()?, true)
    } else {
        (host_port, 22, false)
    };
    anyhow::ensure!(
        !host.is_empty()
            && !host.starts_with('-')
            && host.chars().all(|character| {
                character.is_ascii_alphanumeric() || ".-_:%".contains(character)
            }),
        "host contains unsupported characters"
    );
    anyhow::ensure!(port > 0, "port must be between 1 and 65535");
    let label = user.map_or_else(|| host.to_string(), |user| format!("{user}@{host}"));
    let id_fragment = label
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '-'
            }
        })
        .take(160)
        .collect::<String>();
    Ok(SshProfile {
        id: if explicit_port {
            format!("quick-{id_fragment}-{port}")
        } else {
            format!("quick-{id_fragment}-config")
        },
        label,
        host: host.to_string(),
        user: user.map(str::to_string),
        port,
        identity_file: None,
        use_ssh_config: false,
        inherit_ssh_port: !explicit_port,
        icon: None,
        color: None,
        notifications: false,
        reconnect_policy: settings::ReconnectPolicy::Never,
        reconnect_delay_ms: 1_500,
        reconnect_max_attempts: 5,
        keepalive_seconds: 0,
        connect_on_startup: false,
        remote_working_directory: None,
        port_forwards: Vec::new(),
    })
}

fn validated_mailto_url(selection: &str) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty()
        || candidate.len() > 2048
        || candidate.chars().any(char::is_whitespace)
        || candidate.chars().any(char::is_control)
        || !candidate
            .get(..7)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("mailto:"))
    {
        return None;
    }
    let lower = candidate.to_ascii_lowercase();
    if lower.contains("%0a") || lower.contains("%0d") {
        return None;
    }
    let address = candidate[7..].split('?').next().unwrap_or_default();
    if address.is_empty() || address.contains('/') || !address.contains('@') {
        return None;
    }
    Some(candidate.to_string())
}

fn validated_file_url(selection: &str, working_directory: Option<&Path>) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty() || candidate.len() > 4096 || candidate.chars().any(char::is_control) {
        return None;
    }
    let path = if candidate.starts_with("file:") {
        let url = url::Url::parse(candidate).ok()?;
        if url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        url.to_file_path().ok()?
    } else if let Some(suffix) = candidate.strip_prefix("~/") {
        platform_home_directory()?.join(suffix)
    } else {
        let path = PathBuf::from(candidate);
        if path.is_absolute() {
            path
        } else {
            working_directory?.join(path)
        }
    };
    let path = path.canonicalize().ok()?;
    url::Url::from_file_path(path).ok().map(Into::into)
}

fn stack_contains_tab(node: &DockNode, stack_id: &str, tab_id: &str) -> bool {
    match node {
        DockNode::Split { first, second, .. } => {
            stack_contains_tab(first, stack_id, tab_id)
                || stack_contains_tab(second, stack_id, tab_id)
        }
        DockNode::Tabs(tabs) => {
            tabs.id().as_ref() == stack_id
                && tabs.tabs().iter().any(|tab| tab.id().as_ref() == tab_id)
        }
    }
}

fn active_tab_id(node: &DockNode, stack_id: &str) -> Option<SharedString> {
    match node {
        DockNode::Split { first, second, .. } => {
            active_tab_id(first, stack_id).or_else(|| active_tab_id(second, stack_id))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => {
            tabs.active().map(|tab| tab.id().clone())
        }
        DockNode::Tabs(_) => None,
    }
}

fn find_tab_stack(node: &DockNode, tab_id: &str) -> Option<SharedString> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_tab_stack(first, tab_id).or_else(|| find_tab_stack(second, tab_id))
        }
        DockNode::Tabs(tabs) if tabs.tabs().iter().any(|tab| tab.id().as_ref() == tab_id) => {
            Some(tabs.id().clone())
        }
        DockNode::Tabs(_) => None,
    }
}

fn find_stack_tab_indices(
    node: &DockNode,
    stack_id: &str,
    first_tab: &str,
    second_tab: &str,
) -> Option<(usize, usize)> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_stack_tab_indices(first, stack_id, first_tab, second_tab)
                .or_else(|| find_stack_tab_indices(second, stack_id, first_tab, second_tab))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => {
            let first = tabs
                .tabs()
                .iter()
                .position(|tab| tab.id().as_ref() == first_tab)?;
            let second = tabs
                .tabs()
                .iter()
                .position(|tab| tab.id().as_ref() == second_tab)?;
            Some((first, second))
        }
        DockNode::Tabs(_) => None,
    }
}

fn find_stack<'a>(node: &'a DockNode, stack_id: &str) -> Option<&'a DockTabs> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_stack(first, stack_id).or_else(|| find_stack(second, stack_id))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => Some(tabs),
        DockNode::Tabs(_) => None,
    }
}

fn other_unpinned_tab_selections(tabs: &DockTabs, active_pane_id: &str) -> Vec<DockTabSelection> {
    tabs.tabs()
        .iter()
        .filter(|tab| tab.id().as_ref() != active_pane_id && !tab.is_pinned())
        .map(|tab| DockTabSelection::new(tabs.id().clone(), tab.id().clone()))
        .collect()
}

fn unpinned_tab_selections_right(tabs: &DockTabs, active_pane_id: &str) -> Vec<DockTabSelection> {
    let active_index = tabs
        .tabs()
        .iter()
        .position(|tab| tab.id().as_ref() == active_pane_id)
        .unwrap_or(tabs.tabs().len());
    tabs.tabs()
        .iter()
        .skip(active_index.saturating_add(1))
        .filter(|tab| !tab.is_pinned())
        .map(|tab| DockTabSelection::new(tabs.id().clone(), tab.id().clone()))
        .collect()
}

fn window_snapshot(window: &Window) -> WindowSnapshot {
    let bounds = window.window_bounds();
    // AppKit opens a content rect but reports a frame including the title bar.
    // Saving the frame height would add another title bar on every restore.
    #[cfg(target_os = "macos")]
    let bounds = match bounds {
        WindowBounds::Windowed(frame) => {
            WindowBounds::Windowed(Bounds::new(frame.origin, window.viewport_size()))
        }
        other => other,
    };
    let state = match bounds {
        WindowBounds::Windowed(_) => WindowSnapshotState::Windowed,
        WindowBounds::Maximized(_) => WindowSnapshotState::Maximized,
        WindowBounds::Fullscreen(_) => WindowSnapshotState::Fullscreen,
    };
    let bounds = bounds.get_bounds();
    WindowSnapshot {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round().max(1.0) as u32,
        height: f32::from(bounds.size.height).round().max(1.0) as u32,
        state,
    }
}

fn initial_window_bounds(width: f32, height: f32, cx: &App) -> WindowBounds {
    let mut frame = Bounds::centered(None, size(px(width), px(height)), cx);
    if let Some(display) = cx.primary_display() {
        let visible = display.visible_bounds();
        let margin = px(64.);
        frame.size.width = frame
            .size
            .width
            .min((visible.size.width - margin).max(px(320.)));
        frame.size.height = frame
            .size
            .height
            .min((visible.size.height - margin).max(px(240.)));
        frame.origin = visible.center() - gpui::point(frame.size.width, frame.size.height) * 0.5;
    }
    WindowBounds::Windowed(frame)
}

fn window_bounds_from_snapshot(snapshot: WindowSnapshot, cx: &App) -> Option<WindowBounds> {
    window_bounds_in_visible_area(snapshot, cx.primary_display()?.visible_bounds())
}

fn window_bounds_in_visible_area(
    snapshot: WindowSnapshot,
    mut visible: Bounds<gpui::Pixels>,
) -> Option<WindowBounds> {
    if snapshot.width < 320 || snapshot.height < 240 {
        return None;
    }
    if cfg!(windows) {
        // GPUI restores client bounds; Windows expands them for the native frame.
        // Leave logical-pixel clearance so the title bar remains reachable.
        let inset_x = px(32.0_f32.min(f32::from(visible.size.width) / 4.0));
        let inset_y = px(32.0_f32.min(f32::from(visible.size.height) / 4.0));
        visible.origin.x += inset_x;
        visible.origin.y += inset_y;
        visible.size.width -= inset_x * 2.0;
        visible.size.height -= inset_y * 2.0;
    }
    let visible_width = f32::from(visible.size.width).max(1.0);
    let visible_height = f32::from(visible.size.height).max(1.0);
    let width = (snapshot.width as f32).clamp(320.0_f32.min(visible_width), visible_width);
    let height = (snapshot.height as f32).clamp(240.0_f32.min(visible_height), visible_height);
    let minimum_x = f32::from(visible.origin.x);
    let minimum_y = f32::from(visible.origin.y);
    let maximum_x = minimum_x + visible_width - width;
    let maximum_y = minimum_y + visible_height - height;
    let bounds = Bounds::new(
        gpui::point(
            px((snapshot.x as f32).clamp(minimum_x, maximum_x)),
            px((snapshot.y as f32).clamp(minimum_y, maximum_y)),
        ),
        size(px(width), px(height)),
    );
    Some(match snapshot.state {
        WindowSnapshotState::Windowed => WindowBounds::Windowed(bounds),
        WindowSnapshotState::Maximized => WindowBounds::Maximized(bounds),
        WindowSnapshotState::Fullscreen => WindowBounds::Fullscreen(bounds),
    })
}

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    {
        // Console launchers can pass an inheritable "ignore Ctrl+C" flag to
        // ConPTY children. Restore normal handling before any shell is spawned.
        // SAFETY: a null handler changes only this process's inherited flag.
        // A GUI launch without an attached console needs no reset.
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
    }
    // Cocoa may terminate the process with success instead of returning from
    // the event loop. Reject invalid state paths before starting the GUI.
    let snapshot_path = match workspace_snapshot_path() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Muxt could not initialize its state directory: {error:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let application = gpui_platform::application();
    #[cfg(target_os = "macos")]
    application.on_reopen(reopen_application);
    application.run(move |cx: &mut gpui::App| {
        guic::init(cx);
        #[cfg(target_os = "macos")]
        cx.on_action(handle_windowless_command);
        if let Err(error) = open_application_window(snapshot_path, cx) {
            eprintln!("Muxt could not open its terminal workspace window: {error:#}");
            // The first window failed, so there is no live workspace to save.
            std::process::exit(1);
        }
    });
    std::process::ExitCode::SUCCESS
}

#[cfg(target_os = "macos")]
fn reopen_application(cx: &mut App) {
    let result = if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied())
    {
        window.update(cx, |_, window, _| window.activate_window())
    } else {
        workspace_snapshot_path()
            .and_then(|path| open_application_window(path, cx))
            .map(|_| ())
    };
    if let Err(error) = result {
        eprintln!("Muxt could not reopen its terminal workspace window: {error:#}");
    } else {
        cx.activate(true);
    }
}

#[cfg(target_os = "macos")]
fn handle_windowless_command(action: &InvokeCommand, cx: &mut App) {
    if !cx.windows().is_empty() {
        return;
    }
    // Window actions handle confirmation and persistence while a workspace is open.
    if action.command == WorkspaceCommand::Quit.id() {
        cx.quit();
    } else if action.command == WorkspaceCommand::NewWindow.id() {
        reopen_application(cx);
    }
}

fn open_application_window(
    snapshot_path: PathBuf,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<Root>> {
    let (settings, mut settings_warning) =
        match settings_path().and_then(|path| AppSettings::load_or_create(&path)) {
            Ok(settings) => (settings, None),
            Err(error) => (
                AppSettings::default(),
                Some(format!(
                    "Settings could not be loaded; using defaults: {error}"
                )),
            ),
        };
    cx.set_theme(configured_theme(settings.theme));
    if settings.crash_reports_enabled {
        let crash_reporter = configure_crash_reports(true);
        if let Err(error) = crash_reporter {
            let warning = format!("Crash reporting is unavailable: {error}");
            settings_warning = Some(
                settings_warning
                    .map_or(warning.clone(), |existing| format!("{existing}; {warning}")),
            );
        }
    }
    apply_workspace_key_bindings(&settings, cx);
    let initial_shell_profiles = discover_shell_profiles();
    let initial_ssh_profiles = settings.merged_ssh_profiles();
    cx.set_menus(application_menus(
        CommandAvailability {
            has_pane: true,
            has_session: true,
            tab_count: 1,
            can_persist: true,
            ..CommandAvailability::default()
        },
        &settings,
        &initial_shell_profiles,
        &initial_ssh_profiles,
    ));

    #[cfg(target_os = "macos")]
    let snapshot_path = cx
        .try_global::<LastClosedWorkspace>()
        .map_or(snapshot_path, |workspace| workspace.0.clone());
    open_workspace_window(settings, settings_warning, snapshot_path, cx)
}

fn open_workspace_window(
    settings: AppSettings,
    settings_warning: Option<String>,
    snapshot_path: PathBuf,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<Root>> {
    let restored_window = read_workspace_snapshot_from(&snapshot_path)
        .ok()
        .and_then(|snapshot| snapshot.window)
        .and_then(|snapshot| window_bounds_from_snapshot(snapshot, cx));
    let options = WindowOptions {
        window_min_size: Some(size(px(320.), px(240.))),
        window_bounds: Some(
            restored_window.unwrap_or_else(|| initial_window_bounds(1280., 760., cx)),
        ),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Muxt".into()),
            appears_transparent: cfg!(target_os = "windows"),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        let app =
            cx.new(|cx| TerminalWorkspace::new(settings, settings_warning, snapshot_path, cx));
        if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
            window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        }
        install_window_close_handler(&app, window, cx);
        cx.new(|cx| Root::new(app, window, cx))
    })
}

fn apply_workspace_key_bindings(settings: &AppSettings, cx: &mut App) {
    // Keep component bindings when replacing workspace shortcuts after a reopen or reload.
    let component_bindings = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| !binding.action().as_any().is::<InvokeCommand>())
        .cloned()
        .collect::<Vec<_>>();
    cx.clear_key_bindings();
    cx.bind_keys(component_bindings);
    cx.bind_keys(configured_key_bindings(settings));
}

fn configure_crash_reports(enabled: bool) -> anyhow::Result<()> {
    if enabled {
        install_crash_reporter(platform_state_directory()?.join("crashes"), true)
    } else {
        install_crash_reporter(PathBuf::new(), false)
    }
}

fn configured_key_bindings(settings: &AppSettings) -> Vec<KeyBinding> {
    settings
        .effective_keymap()
        .iter()
        .filter(|(_, binding)| !binding.trim().is_empty())
        .map(|(command, binding)| {
            let mut context = "MuxtWorkspace";
            if command == WorkspaceCommand::Copy.id()
                && let Ok(key) = gpui::Keystroke::parse(binding.trim())
                && key.key == "c"
            {
                if key.modifiers == gpui::Modifiers::control() {
                    // Leave Ctrl+C to the PTY when the terminal has nothing to copy.
                    context =
                        "MuxtWorkspace && !MuxtFilePane && (!GuicTerminal || TerminalSelection)";
                } else if key.modifiers == gpui::Modifiers::secondary_key() {
                    // The file pane handles its own native file-copy shortcut.
                    context = "MuxtWorkspace && !MuxtFilePane";
                }
            }
            KeyBinding::new(
                binding,
                InvokeCommand {
                    command: command.clone(),
                },
                Some(context),
            )
        })
        .collect()
}

/// Presents the same commands, nested profiles, and enabled states as the native menu.
#[cfg(target_os = "windows")]
fn in_window_menu_items(items: &[AppMenuItem]) -> Vec<GuicMenuItem> {
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            AppMenuItem::Separator => Some(GuicMenuItem::separator()),
            AppMenuItem::Submenu(menu) => Some(
                GuicMenuItem::new(format!("menu:{index}"), format!("{} ›", menu.name))
                    .disabled(menu.disabled || menu.items.is_empty()),
            ),
            AppMenuItem::Action {
                name,
                action,
                disabled,
                checked,
                ..
            } => {
                let command = action.as_any().downcast_ref::<InvokeCommand>()?;
                let item =
                    GuicMenuItem::new(command.command.clone(), name.clone()).disabled(*disabled);
                Some(if *checked {
                    item.icon(guic::icons::IconName::Check)
                } else {
                    item
                })
            }
            AppMenuItem::SystemMenu(_) => None,
        })
        .collect()
}

fn application_menus(
    availability: CommandAvailability,
    settings: &AppSettings,
    shell_profiles: &[TerminalShellProfile],
    ssh_profiles: &[SshProfile],
) -> Vec<AppMenu> {
    let action = |command: WorkspaceCommand| {
        debug_assert_eq!(command.metadata().category, command.menu().title());
        AppMenuItem::action(
            command.title(),
            InvokeCommand {
                command: command.id().to_string(),
            },
        )
        .disabled(!command_is_available(command, availability))
    };
    let mut application_items = vec![
        action(WorkspaceCommand::ShowAbout),
        action(WorkspaceCommand::ShowSettings),
        action(WorkspaceCommand::ExportSettings),
        action(WorkspaceCommand::ImportSettings),
        AppMenuItem::separator(),
    ];
    #[cfg(target_os = "macos")]
    application_items.push(AppMenuItem::os_submenu(
        "Services",
        gpui::SystemMenuType::Services,
    ));
    #[cfg(target_os = "macos")]
    application_items.extend([
        AppMenuItem::separator(),
        action(WorkspaceCommand::HideApplication),
        action(WorkspaceCommand::HideOtherApplications),
        AppMenuItem::separator(),
    ]);
    application_items.push(action(WorkspaceCommand::Quit));

    let dynamic_action = |label: String, command: String, disabled: bool| {
        AppMenuItem::action(label, InvokeCommand { command }).disabled(disabled)
    };
    let terminal_profile_items = shell_profiles
        .iter()
        .map(|profile| {
            dynamic_action(
                profile.label().to_string(),
                format!("shell:{}", profile.id()),
                !profile.is_available(),
            )
        })
        .collect::<Vec<_>>();
    let ssh_profile_items = ssh_profiles
        .iter()
        .map(|profile| dynamic_action(profile.label.clone(), format!("ssh:{}", profile.id), false))
        .collect::<Vec<_>>();
    let sftp_profile_items = ssh_profiles
        .iter()
        .map(|profile| dynamic_action(profile.label.clone(), format!("sftp:{}", profile.id), false))
        .collect::<Vec<_>>();
    let workspace_items = settings
        .named_workspaces
        .iter()
        .map(|workspace| {
            dynamic_action(
                workspace.label.clone(),
                format!("named:{}", workspace.id),
                false,
            )
        })
        .collect::<Vec<_>>();

    vec![
        AppMenu::new("Muxt").items(application_items),
        AppMenu::new("File").items([
            action(WorkspaceCommand::NewTerminal),
            AppMenuItem::submenu(
                AppMenu::new("New Terminal With Profile").items(terminal_profile_items),
            ),
            action(WorkspaceCommand::NewWindow),
            action(WorkspaceCommand::OpenLocalFiles),
            action(WorkspaceCommand::OpenSsh),
            AppMenuItem::submenu(AppMenu::new("Open SSH Profile").items(ssh_profile_items)),
            action(WorkspaceCommand::OpenSftp),
            AppMenuItem::submenu(AppMenu::new("Open SFTP Profile").items(sftp_profile_items)),
            action(WorkspaceCommand::QuickConnectSsh),
            action(WorkspaceCommand::QuickConnectSftp),
            action(WorkspaceCommand::OpenSshConfig),
            AppMenuItem::separator(),
            action(WorkspaceCommand::ReopenClosedTab),
            action(WorkspaceCommand::ClosePane),
            action(WorkspaceCommand::CloseWindow),
        ]),
        AppMenu::new("Edit").items([
            AppMenuItem::os_action(
                "Copy",
                InvokeCommand {
                    command: WorkspaceCommand::Copy.id().into(),
                },
                OsAction::Copy,
            )
            .disabled(!command_is_available(WorkspaceCommand::Copy, availability)),
            AppMenuItem::os_action(
                "Paste",
                InvokeCommand {
                    command: WorkspaceCommand::Paste.id().into(),
                },
                OsAction::Paste,
            )
            .disabled(!command_is_available(WorkspaceCommand::Paste, availability)),
            AppMenuItem::os_action(
                "Select All",
                InvokeCommand {
                    command: WorkspaceCommand::SelectAll.id().into(),
                },
                OsAction::SelectAll,
            )
            .disabled(!command_is_available(
                WorkspaceCommand::SelectAll,
                availability,
            )),
            action(WorkspaceCommand::ClearSelection),
            action(WorkspaceCommand::ClearTerminal),
            AppMenuItem::separator(),
            action(WorkspaceCommand::SearchSelection),
            action(WorkspaceCommand::OpenSelectedLink),
            action(WorkspaceCommand::CopySelectedLink),
        ]),
        AppMenu::new("View").items([
            action(WorkspaceCommand::ShowPalette),
            action(WorkspaceCommand::Search),
            action(WorkspaceCommand::SearchNext),
            action(WorkspaceCommand::SearchPrevious),
            action(WorkspaceCommand::ToggleSearchCaseSensitive),
            action(WorkspaceCommand::ToggleSearchWholeWord),
            action(WorkspaceCommand::ToggleSearchRegex),
            action(WorkspaceCommand::ToggleSearchSelectionOnly),
            action(WorkspaceCommand::ToggleSearchCommandOutput),
            AppMenuItem::separator(),
            action(WorkspaceCommand::ToggleNavigator),
            action(WorkspaceCommand::TogglePaneZoom),
            action(WorkspaceCommand::ZoomIn),
            action(WorkspaceCommand::ZoomOut),
            action(WorkspaceCommand::ResetZoom),
            action(WorkspaceCommand::ToggleFullScreen),
        ]),
        AppMenu::new("Terminal").items([
            action(WorkspaceCommand::SplitRight),
            action(WorkspaceCommand::SplitDown),
            action(WorkspaceCommand::ResizePaneLeft),
            action(WorkspaceCommand::ResizePaneRight),
            action(WorkspaceCommand::ResizePaneUp),
            action(WorkspaceCommand::ResizePaneDown),
            action(WorkspaceCommand::BalancePanes),
            action(WorkspaceCommand::DuplicateTab),
            action(WorkspaceCommand::RenameTab),
            action(WorkspaceCommand::CloseOtherTabs),
            action(WorkspaceCommand::CloseTabsRight),
            action(WorkspaceCommand::ScrollToBottom),
            action(WorkspaceCommand::CreateTmuxSession),
            AppMenuItem::separator(),
            action(WorkspaceCommand::RestartTerminal),
            action(WorkspaceCommand::TerminateTerminal),
            action(WorkspaceCommand::ForceCloseTerminal),
        ]),
        AppMenu::new("Workspace").items([
            action(WorkspaceCommand::OpenProjectDirectory),
            action(WorkspaceCommand::CreateNamedWorkspace),
            action(WorkspaceCommand::RenameNamedWorkspace),
            action(WorkspaceCommand::DuplicateNamedWorkspace),
            AppMenuItem::submenu(AppMenu::new("Switch Workspace").items(workspace_items)),
            action(WorkspaceCommand::ExportWorkspace),
            action(WorkspaceCommand::ImportWorkspace),
            action(WorkspaceCommand::RecoverWorkspace),
            AppMenuItem::separator(),
            action(WorkspaceCommand::SaveWorkspace),
            action(WorkspaceCommand::RestoreWorkspace),
            action(WorkspaceCommand::ResetWorkspace),
        ]),
        AppMenu::new("Window").items([
            action(WorkspaceCommand::MinimizeWindow),
            action(WorkspaceCommand::ToggleFullScreen),
            AppMenuItem::separator(),
            action(WorkspaceCommand::CloseWindow),
        ]),
        AppMenu::new("Help").items([
            action(WorkspaceCommand::OpenDocumentation),
            action(WorkspaceCommand::ShowKeyboardShortcuts),
            action(WorkspaceCommand::ShowDiagnostics),
            AppMenuItem::separator(),
            action(WorkspaceCommand::ReportIssue),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualContext as _};

    fn relative_luminance(color: gpui::Hsla) -> f32 {
        let color = color.to_rgb();
        let linear = |component: f32| {
            if component <= 0.04045 {
                component / 12.92
            } else {
                ((component + 0.055) / 1.055).powf(2.4)
            }
        };
        linear(color.r) * 0.2126 + linear(color.g) * 0.7152 + linear(color.b) * 0.0722
    }

    fn contrast_ratio(first: gpui::Hsla, second: gpui::Hsla) -> f32 {
        let foreground = first.to_rgb();
        let background = second.to_rgb();
        let composed = gpui::Rgba {
            r: foreground.r * foreground.a + background.r * (1.0 - foreground.a),
            g: foreground.g * foreground.a + background.g * (1.0 - foreground.a),
            b: foreground.b * foreground.a + background.b * (1.0 - foreground.a),
            a: 1.0,
        };
        let first = relative_luminance(composed.into());
        let second = relative_luminance(second);
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    fn menu_command_ids(items: &[AppMenuItem], output: &mut HashSet<String>) {
        for item in items {
            match item {
                AppMenuItem::Action { action, .. } => {
                    if let Some(action) = action.as_any().downcast_ref::<InvokeCommand>() {
                        output.insert(action.command.clone());
                    }
                }
                AppMenuItem::Submenu(menu) => menu_command_ids(&menu.items, output),
                AppMenuItem::Separator | AppMenuItem::SystemMenu(_) => {}
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_terminal_titles_use_shell_labels_and_preserve_explicit_osc_titles() {
        let profiles = discover_shell_profiles();
        let default = profiles
            .iter()
            .find(|profile| profile.is_default())
            .expect("default shell");
        assert_eq!(&terminal_title("default", None, &profiles), default.label());
        let mut model = TerminalModel::new(80, 24);
        for (id, path, label) in [
            (
                "pwsh",
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                "PowerShell",
            ),
            (
                "powershell",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                "Windows PowerShell",
            ),
            ("cmd", r"C:\WINDOWS\system32\CMD.EXE", "Command Prompt"),
        ] {
            assert_eq!(terminal_title(id, Some(2), &profiles).as_ref(), label);
            assert_eq!(terminal_title(path, Some(3), &profiles).as_ref(), label);
            model.write(&format!("\x1b]0;{path}\x07"));
            assert_eq!(
                reported_terminal_title(model.title(), &profiles).as_ref(),
                label
            );
        }
        for title in [
            "pwsh.exe",
            "PowerShell 7 - muxt",
            r"Build - C:\src\muxt",
            "Editor",
        ] {
            model.write(&format!("\x1b]2;{title}\x07"));
            assert_eq!(
                reported_terminal_title(model.title(), &profiles).as_ref(),
                title
            );
        }
    }

    #[cfg(windows)]
    #[gpui::test]
    fn restored_windows_tabs_only_shorten_automatic_titles(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace fixture");
        let settings = AppSettings {
            default_profile: "muxt-missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        workspace.update(cx, |workspace, cx| {
            let path = r"C:\Program Files\PowerShell\7\pwsh.exe";
            let mut snapshot = workspace.snapshot();
            snapshot.panes[0].title = path.into();
            workspace
                .restore_snapshot(snapshot.clone(), cx)
                .expect("restore automatic title");
            assert_eq!(workspace.panes[0].title.as_ref(), "PowerShell");

            snapshot.panes[0].custom_title = true;
            workspace
                .restore_snapshot(snapshot, cx)
                .expect("restore renamed tab");
            assert_eq!(workspace.panes[0].title.as_ref(), path);
            workspace
                .closed_tabs
                .push_front(pane_snapshot(&workspace.panes[0]));
            workspace.reopen_closed_tab(cx);
            let reopened = workspace.active_pane().expect("reopened tab");
            assert!(reopened.custom_title);
            assert_eq!(reopened.title.as_ref(), path);
        });
    }

    fn sample_snapshot() -> TerminalWorkspaceSnapshot {
        TerminalWorkspaceSnapshot {
            version: WORKSPACE_SNAPSHOT_VERSION,
            layout: DockLayout::new(DockNode::Tabs(DockTabs::new(
                "main",
                vec![DockTab::new("terminal-1", "Terminal 1", "default")],
            ))),
            panes: vec![TerminalPaneSnapshot {
                id: "terminal-1".to_string(),
                title: "Terminal 1".to_string(),
                custom_title: false,
                shell: "default".to_string(),
                working_directory: Some(PathBuf::from("/tmp")),
                columns: 120,
                rows: 32,
                lifecycle: TerminalPaneLifecycleSnapshot::Running,
                dirty: true,
                busy: false,
            }],
            active_stack_id: "main".to_string(),
            active_pane_id: "terminal-1".to_string(),
            next_pane: 2,
            next_stack: 2,
            window: Some(WindowSnapshot {
                x: 100,
                y: 80,
                width: 1280,
                height: 760,
                state: WindowSnapshotState::Windowed,
            }),
            navigator_visible: false,
            navigator_width: DEFAULT_NAVIGATOR_WIDTH,
            navigator_collapsed: false,
            pane_zoomed: false,
            terminal_font_size: 14,
            search_options: WorkspaceSearchOptions::default(),
        }
    }

    #[test]
    fn workspace_snapshot_roundtrips_layout_and_pane_metadata() {
        let snapshot = sample_snapshot();
        validate_workspace_snapshot(&snapshot).expect("snapshot should be valid");

        let json =
            serde_json::to_string(&snapshot).expect("workspace snapshot should serialize to JSON");
        let restored: TerminalWorkspaceSnapshot =
            serde_json::from_str(&json).expect("workspace snapshot should deserialize from JSON");

        assert_eq!(restored, snapshot);
        assert_eq!(restored.layout.tab_count(), 1);
        assert_eq!(
            restored.panes[0].working_directory,
            Some(PathBuf::from("/tmp"))
        );
    }

    #[test]
    fn built_in_themes_keep_terminal_text_at_accessible_contrast() {
        for preference in [
            ThemePreference::Light,
            ThemePreference::Dark,
            ThemePreference::HighContrastLight,
            ThemePreference::HighContrastDark,
        ] {
            let theme = configured_theme(preference);
            assert!(
                contrast_ratio(theme.foreground(), theme.background()) >= 4.5,
                "{preference:?} foreground must meet WCAG AA text contrast"
            );
            for surface in [theme.background(), theme.muted()] {
                let contrast = contrast_ratio(theme.muted_foreground(), surface);
                assert!(
                    contrast >= 4.5,
                    "{preference:?} secondary text contrast: {contrast}"
                );
            }
            eprintln!(
                "{preference:?}: foreground={:.2}, secondary/placeholder={:.2}, secondary on muted={:.2}, disabled foreground={:.2}",
                contrast_ratio(theme.foreground(), theme.background()),
                contrast_ratio(theme.muted_foreground(), theme.background()),
                contrast_ratio(theme.muted_foreground(), theme.muted()),
                contrast_ratio(theme.foreground().opacity(0.45), theme.background())
            );
        }
    }

    #[test]
    fn menus_palette_registry_and_default_bindings_share_command_ids() {
        let mut menu_ids = HashSet::new();
        for menu in application_menus(
            CommandAvailability {
                has_pane: true,
                has_session: true,
                has_selection: true,
                has_link: true,
                has_multiple_panes: true,
                tab_count: 3,
                tab_index: 1,
                has_search_results: true,
                has_closed_tab: true,
                can_persist: true,
                has_saved_workspace: true,
            },
            &AppSettings::default(),
            &[],
            &[],
        ) {
            menu_command_ids(&menu.items, &mut menu_ids);
        }
        let commands_without_application_menu = [
            WorkspaceCommand::FocusPreviousPane,
            WorkspaceCommand::FocusNextPane,
            WorkspaceCommand::FocusPaneLeft,
            WorkspaceCommand::FocusPaneRight,
            WorkspaceCommand::FocusPaneUp,
            WorkspaceCommand::FocusPaneDown,
            WorkspaceCommand::PreviousCommand,
            WorkspaceCommand::NextCommand,
            WorkspaceCommand::MoveTabLeft,
            WorkspaceCommand::MoveTabRight,
            WorkspaceCommand::MoveTabToPreviousPane,
            WorkspaceCommand::MoveTabToNextPane,
            WorkspaceCommand::TogglePinTab,
        ];
        for command in WorkspaceCommand::ALL {
            let expected_in_menu = !commands_without_application_menu.contains(&command)
                && (cfg!(target_os = "macos")
                    || !matches!(
                        command,
                        WorkspaceCommand::HideApplication | WorkspaceCommand::HideOtherApplications
                    ));
            assert_eq!(
                menu_ids.contains(command.id()),
                expected_in_menu,
                "{} has incorrect platform menu visibility",
                command.id()
            );
            assert_eq!(
                WorkspaceCommand::from_id(command.id()),
                Some(command),
                "palette registry id must dispatch to the same command"
            );
        }
        for command_id in AppSettings::default().keymap.keys() {
            assert!(
                menu_ids.contains(command_id)
                    || commands_without_application_menu
                        .iter()
                        .any(|command| command.id() == command_id),
                "default binding {command_id} is absent from application menus and intentional omissions"
            );
        }
    }

    #[test]
    fn native_menus_include_dynamic_remote_and_workspace_targets() {
        let profile = quick_connect_profile("deploy@example.test:2222")
            .expect("test SSH destination should be valid");
        let mut settings = AppSettings::default();
        settings.named_workspaces.push(NamedWorkspace {
            id: "operations".into(),
            label: "Operations".into(),
            last_opened_ms: 1,
        });
        let mut ids = HashSet::new();
        for menu in application_menus(
            CommandAvailability {
                ..CommandAvailability::default()
            },
            &settings,
            &[],
            &[profile],
        ) {
            menu_command_ids(&menu.items, &mut ids);
        }
        assert!(ids.contains("ssh:quick-deploy-example.test-2222"));
        assert!(ids.contains("sftp:quick-deploy-example.test-2222"));
        assert!(ids.contains("named:operations"));
    }

    #[test]
    fn paste_preview_is_bounded_and_exposes_control_characters() {
        let preview = paste_preview("Terminal 1", "echo ok\n\x1b[31m\u{202e}text");
        assert!(preview.contains("Destination: Terminal 1"));
        assert!(preview.contains("\\n"));
        assert!(!preview.contains('\x1b'));
        assert!(!preview.contains('\u{202e}'));
        let long = paste_preview("日本語", &"語".repeat(1000));
        assert!(long.ends_with('…'));
        assert!(long.len() < 1024);
    }

    #[test]
    fn multiline_paste_confirmation_policy_is_explicit() {
        assert!(!paste_requires_confirmation("echo safe", true));
        assert!(paste_requires_confirmation("echo one\necho two", true));
        assert!(paste_requires_confirmation("echo one\recho two", true));
        assert!(!paste_requires_confirmation("echo one\necho two", false));
    }

    #[test]
    fn command_availability_disables_context_dependent_actions() {
        let empty = CommandAvailability::default();
        assert!(command_is_available(WorkspaceCommand::NewTerminal, empty));
        assert!(command_is_available(WorkspaceCommand::OpenSsh, empty));
        assert!(command_is_available(WorkspaceCommand::OpenSftp, empty));
        assert!(!command_is_available(WorkspaceCommand::Copy, empty));
        assert!(!command_is_available(WorkspaceCommand::SplitRight, empty));
        assert!(!command_is_available(
            WorkspaceCommand::ReopenClosedTab,
            empty
        ));

        let active = CommandAvailability {
            has_pane: true,
            has_session: true,
            has_selection: true,
            has_link: true,
            has_multiple_panes: true,
            tab_index: 1,
            tab_count: 3,
            has_search_results: true,
            has_closed_tab: true,
            can_persist: true,
            has_saved_workspace: true,
        };
        for command in WorkspaceCommand::ALL {
            assert!(
                command_is_available(command, active),
                "{} should be available in a fully populated workspace",
                command.id()
            );
        }
    }

    #[test]
    fn command_palette_is_generated_from_the_complete_registry() {
        let settings = AppSettings::default();
        let availability = CommandAvailability {
            has_pane: true,
            has_session: true,
            has_selection: true,
            has_link: true,
            has_multiple_panes: true,
            tab_index: 1,
            tab_count: 3,
            has_search_results: true,
            has_closed_tab: true,
            can_persist: true,
            has_saved_workspace: true,
        };
        let items = command_palette_items(&settings, &[], availability);
        let ids = items
            .iter()
            .map(|item| item.id().as_ref())
            .collect::<HashSet<_>>();

        assert_eq!(ids.len(), WorkspaceCommand::ALL.len());
        for command in WorkspaceCommand::ALL {
            assert!(ids.contains(command.id()));
            assert_eq!(command.metadata().category, command.menu().title());
        }
    }

    #[test]
    fn accessible_terminal_text_preserves_wrapped_lines_and_utf8_boundaries() {
        let mut model = TerminalModel::new(5, 4);
        model.write("hello world\r\n終");
        let text = accessible_terminal_text(&model);

        assert!(text.contains("hello world"));
        assert!(text.contains('終'));
        assert!(text.is_char_boundary(text.len()));
        assert!(text.len() <= 16_384);
    }

    #[test]
    fn close_confirmation_bypasses_only_clean_local_shells_by_default() {
        assert!(!close_requires_confirmation(
            true,
            false,
            false,
            true,
            &PaneLifecycle::Idle
        ));
        assert!(close_requires_confirmation(
            true,
            false,
            false,
            true,
            &PaneLifecycle::Busy
        ));
        assert!(close_requires_confirmation(
            true,
            false,
            true,
            true,
            &PaneLifecycle::Idle
        ));
        assert!(!close_requires_confirmation(
            false,
            true,
            true,
            true,
            &PaneLifecycle::Busy
        ));
    }

    #[test]
    fn workspace_snapshot_rejects_unrepresentable_geometry_and_counters() {
        for (columns, rows) in [(513, 24), (96, 257), (512, 256)] {
            let mut snapshot = sample_snapshot();
            snapshot.panes[0].columns = columns;
            snapshot.panes[0].rows = rows;
            assert!(validate_workspace_snapshot(&snapshot).is_err());
        }
        let mut snapshot = sample_snapshot();
        snapshot.next_pane = usize::MAX;
        assert!(validate_workspace_snapshot(&snapshot).is_err());
        snapshot.next_pane = 2;
        snapshot.next_stack = usize::MAX;
        assert!(validate_workspace_snapshot(&snapshot).is_err());
    }

    #[test]
    fn workspace_snapshot_rejects_corrupt_identity_and_geometry() {
        let mut mismatched = sample_snapshot();
        mismatched.panes[0].id = "missing-from-layout".to_string();
        assert!(validate_workspace_snapshot(&mismatched).is_err());

        let mut invalid_size = sample_snapshot();
        invalid_size.panes[0].columns = 0;
        assert!(validate_workspace_snapshot(&invalid_size).is_err());

        let mut invalid_active = sample_snapshot();
        invalid_active.active_stack_id = "missing-stack".to_string();
        assert!(validate_workspace_snapshot(&invalid_active).is_err());
    }

    #[test]
    fn missing_openssh_tools_are_detected_without_launching_a_process() {
        let directory =
            std::env::temp_dir().join(format!("muxt-missing-openssh-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("temporary directory should be created");
        let search_path = env::join_paths([&directory]).expect("test search path should encode");

        assert!(find_executable_in_path("ssh", Some(&search_path)).is_none());
        assert!(find_executable_in_path("sftp", Some(&search_path)).is_none());

        fs::remove_dir_all(directory).expect("temporary directory should be removed");
    }

    #[cfg(unix)]
    #[test]
    fn executable_discovery_skips_non_executable_path_entries() {
        use std::os::unix::fs::PermissionsExt as _;
        let blocked = tempfile::tempdir().expect("non-executable directory");
        let available = tempfile::tempdir().expect("executable directory");
        for (directory, mode) in [(blocked.path(), 0o600), (available.path(), 0o700)] {
            let path = directory.join("ssh");
            fs::write(&path, "fixture").expect("fixture file");
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("permissions");
        }
        let search_path = env::join_paths([blocked.path(), available.path()]).expect("PATH");
        assert_eq!(
            find_executable_in_path("ssh", Some(&search_path)),
            Some(available.path().join("ssh"))
        );
    }

    #[test]
    fn new_workspace_never_overwrites_a_locked_or_unindexed_snapshot() {
        let directory = tempfile::tempdir().expect("fixture");
        let path = directory.path().join("named.json");
        let snapshot = sample_snapshot();
        let lock = acquire_workspace_lock(&path).expect("owner");
        assert!(create_workspace_snapshot(&path, &snapshot).is_err());
        assert!(!path.exists());
        drop(lock);
        let lock = create_workspace_snapshot(&path, &snapshot).expect("create");
        assert!(acquire_workspace_lock(&path).is_err());
        drop(lock);
        fs::write(&path, b"orphaned data").expect("existing snapshot");
        assert!(create_workspace_snapshot(&path, &snapshot).is_err());
        assert_eq!(fs::read(&path).expect("snapshot"), b"orphaned data");
        let other = directory.path().join("other.json");
        fs::write(other.with_extension("json.backup"), b"backup").expect("backup");
        assert!(create_workspace_snapshot(&other, &snapshot).is_err());
        assert!(!other.exists());
    }

    #[test]
    fn workspace_snapshot_atomic_write_and_backup_recovery() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock should be after epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "guic-terminal-workspace-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary directory should be created");
        let path = directory.join("workspace.json");
        let backup = path.with_extension("json.backup");

        let snapshot = sample_snapshot();
        write_workspace_snapshot_to(&path, &snapshot).expect("snapshot should write atomically");
        assert_eq!(
            read_workspace_snapshot_from(&path).expect("snapshot should read"),
            snapshot
        );
        assert!(!path.with_extension("json.tmp").exists());

        let mut updated = snapshot.clone();
        updated.terminal_font_size = 18;
        write_workspace_snapshot_to(&path, &updated)
            .expect("snapshot should replace an existing file");
        assert_eq!(
            read_workspace_snapshot_from(&path).expect("updated snapshot should read"),
            updated
        );
        assert!(!path.with_extension("json.tmp").exists());
        assert!(!backup.exists());

        fs::copy(&path, &backup).expect("backup should be created");
        fs::write(&path, b"not valid JSON").expect("primary should be corrupted for the test");
        assert_eq!(
            read_workspace_snapshot_from(&path).expect("backup should recover"),
            updated
        );

        fs::remove_dir_all(directory).expect("temporary directory should be removed");
    }

    #[test]
    fn workspace_snapshot_full_disk_failure_preserves_the_previous_file() {
        let directory = std::env::temp_dir().join(format!(
            "muxt-workspace-full-disk-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary directory should be created");
        let path = directory.join("workspace.json");
        let original = b"previous durable workspace";
        fs::write(&path, original).expect("existing workspace should be written");

        let error = atomic_replace_workspace_file(&path, b"replacement", |file, bytes| {
            file.write_all(&bytes[..4])?;
            Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated full disk",
            ))
        })
        .expect_err("a full disk must abort the atomic replacement");
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(std::io::ErrorKind::StorageFull)
        );
        assert_eq!(
            fs::read(&path).expect("the previous workspace should remain readable"),
            original
        );
        assert!(!path.with_extension("json.tmp").exists());
        assert!(!path.with_extension("json.backup").exists());

        fs::remove_dir_all(directory).expect("temporary directory should be removed");
    }

    #[test]
    fn workspace_snapshot_migrates_version_zero_metadata() {
        let directory = std::env::temp_dir().join(format!(
            "muxt-workspace-migration-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary directory should be created");
        let path = directory.join("workspace.json");
        let mut value = serde_json::to_value(sample_snapshot()).expect("snapshot serializes");
        value["version"] = serde_json::Value::from(0);
        let object = value
            .as_object_mut()
            .expect("snapshot should serialize as an object");
        object.remove("window");
        object.remove("navigator_visible");
        object.remove("navigator_width");
        object.remove("pane_zoomed");
        object.remove("terminal_font_size");
        value["panes"][0]
            .as_object_mut()
            .expect("pane should serialize as an object")
            .remove("custom_title");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&value).expect("legacy snapshot serializes"),
        )
        .expect("legacy snapshot is written");

        let migrated = decode_workspace_snapshot(&path).expect("legacy snapshot migrates");
        assert_eq!(migrated.version, WORKSPACE_SNAPSHOT_VERSION);
        assert_eq!(migrated.window, None);
        assert_eq!(migrated.terminal_font_size, 0);
        assert_eq!(migrated.navigator_width, DEFAULT_NAVIGATOR_WIDTH);
        assert!(!migrated.panes[0].custom_title);

        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[cfg(unix)]
    #[test]
    fn command_discovery_bounds_output_and_waits_for_success() {
        for script in [
            "sleep 5",
            "yes x",
            "printf session; exit 1",
            "exec 1>&-; sleep 5",
        ] {
            let started = Instant::now();
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", script]);
            assert!(bounded_discovery_output(&mut command).is_none());
            assert!(started.elapsed() < Duration::from_secs(3));
        }
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "printf session"]);
        assert_eq!(
            bounded_discovery_output(&mut command),
            Some(b"session".to_vec())
        );
    }

    #[gpui::test]
    fn settings_conflict_does_not_switch_the_workspace_or_lose_its_lock(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("current.json");
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) =
            cx.add_window_view(|_, cx| TerminalWorkspace::new(settings, None, path.clone(), cx));
        workspace.update(cx, |workspace, _| {
            let label = format!("audit-{}", std::process::id());
            let snapshot = workspace.snapshot();
            workspace
                .settings
                .source_bytes
                .replace(Some(b"stale".to_vec()));
            let (id, orphan) = available_workspace_path(&label, &[]).expect("new path");
            let error = workspace
                .register_workspace(&label, &snapshot)
                .expect_err("conflicting settings");
            assert!(error.to_string().contains("settings changed on disk"));
            assert_eq!(workspace.snapshot_path, path);
            assert!(workspace.settings.named_workspaces.is_empty());
            assert!(acquire_workspace_lock(&path).is_err());
            assert_eq!(
                read_workspace_snapshot_from(&orphan).expect("retained copy"),
                snapshot
            );
            assert_ne!(
                available_workspace_path(&label, &[]).expect("retry path").0,
                id
            );
            fs::remove_file(orphan).expect("clean up test snapshot");
        });
    }

    #[gpui::test]
    fn workspace_restore_does_not_launch_tasks_or_unrecognized_commands(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace fixture");
        let settings = AppSettings {
            default_profile: "muxt-missing-test-shell".into(),
            task_profiles: vec![TaskProfile {
                id: "test".into(),
                label: "Task requiring confirmation".into(),
                executable: "muxt-missing-test-task".into(),
                arguments: Vec::new(),
                working_directory: None,
                environment: Default::default(),
                confirm_before_run: true,
            }],
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        for shell in [
            "task:test",
            "muxt-untrusted-snapshot-command",
            "ssh:missing",
            "tmux:missing",
        ] {
            workspace.update(cx, |workspace, cx| {
                let mut snapshot = workspace.snapshot();
                snapshot.panes[0].dirty = true;
                snapshot.panes[0].busy = true;
                snapshot.panes[0].shell = shell.into();
                workspace
                    .restore_snapshot(snapshot, cx)
                    .expect("restore metadata");
                let pane = &workspace.panes[0];
                assert!(pane.session.is_none());
                assert!(matches!(pane.lifecycle, PaneLifecycle::Disconnected));
                assert_eq!(pane.shell.as_ref(), shell);
                assert!(!pane.status.busy && !pane.status.dirty);
                let output = accessible_terminal_text(&pane.model.borrow());
                assert!(output.contains("Restart Terminal"));
                assert!(!output.contains("workspace metadata"));
                assert!(command_is_available(
                    WorkspaceCommand::RestartTerminal,
                    workspace.command_availability()
                ));
                assert!(workspace.confirm_pane_launch(shell));
                for command in [
                    WorkspaceCommand::SplitRight,
                    WorkspaceCommand::DuplicateTab,
                    WorkspaceCommand::RestartTerminal,
                ] {
                    assert_eq!(
                        workspace.launch_target(command),
                        Some(("terminal-1", shell))
                    );
                }
                workspace.closed_tabs.push_front(pane_snapshot(pane));
                assert_eq!(
                    workspace.launch_target(WorkspaceCommand::ReopenClosedTab),
                    Some(("terminal-1", shell))
                );
            });
        }
    }

    #[test]
    fn legacy_nested_splits_restore_unique_resize_targets() {
        fn remove_split_ids(node: &mut serde_json::Value) {
            if let Some(split) = node.get_mut("Split") {
                split
                    .as_object_mut()
                    .expect("split is an object")
                    .remove("id");
                remove_split_ids(&mut split["first"]);
                remove_split_ids(&mut split["second"]);
            }
        }

        let mut snapshot = sample_snapshot();
        for number in 2..=3 {
            let mut pane = snapshot.panes[0].clone();
            pane.id = format!("terminal-{number}");
            pane.title = format!("Terminal {number}");
            snapshot.panes.push(pane);
        }
        let tabs = |stack, pane| {
            DockNode::Tabs(DockTabs::new(
                stack,
                vec![DockTab::new(pane, pane, "default")],
            ))
        };
        snapshot.layout = DockLayout::new(DockNode::horizontal(
            tabs("main", "terminal-1"),
            DockNode::horizontal(
                tabs("middle", "terminal-2"),
                tabs("right", "terminal-3"),
                600,
            ),
            400,
        ));
        assert!(snapshot.layout.select_tab("right", "terminal-3"));
        snapshot.active_stack_id = "right".into();
        snapshot.active_pane_id = "terminal-3".into();
        snapshot.next_pane = 4;
        let mut value = serde_json::to_value(&snapshot).expect("snapshot serializes");
        remove_split_ids(&mut value["layout"]["root"]);
        value["layout"]
            .as_object_mut()
            .expect("layout is an object")
            .remove("next_split_id");
        let directory =
            std::env::temp_dir().join(format!("muxt-legacy-split-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("temporary directory exists");
        let path = directory.join("workspace.json");
        fs::write(
            &path,
            serde_json::to_vec(&value).expect("legacy snapshot serializes"),
        )
        .expect("legacy snapshot is written");
        let restored = decode_workspace_snapshot(&path).expect("legacy snapshot decodes");
        let mut layout = normalize_legacy_split_ratios(restored.layout);
        let DockNode::Split {
            id: outer_id,
            second,
            ..
        } = layout.root()
        else {
            panic!("outer split is preserved");
        };
        let DockNode::Split { id: inner_id, .. } = second.as_ref() else {
            panic!("inner split is preserved");
        };
        assert!(!outer_id.is_empty());
        assert!(!inner_id.is_empty());
        assert_ne!(outer_id, inner_id);
        let outer_id = outer_id.clone();
        let inner_id = inner_id.clone();
        assert!(layout.apply(&DockCommand::ResizeSplit(
            DockSplitResize::new("middle", DockAxis::Horizontal, 20).split_id(outer_id.clone())
        )));
        let DockNode::Split {
            id, ratio, second, ..
        } = layout.root()
        else {
            panic!("resizing preserves the outer split");
        };
        assert_eq!(id, &outer_id);
        assert_eq!(*ratio, 20);
        assert!(
            matches!(second.as_ref(), DockNode::Split { id, ratio: 600, .. } if id == &inner_id)
        );
        assert_eq!(layout.focused_stack_id().map(AsRef::as_ref), Some("right"));
        assert_eq!(layout.tab_count(), 3);
        let roundtrip = DockLayout::from_json(&layout.to_json().expect("layout serializes"))
            .expect("layout restores");
        assert_eq!(roundtrip, layout);
        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn compact_split_resize_supports_nearly_full_range() {
        let mut layout = DockLayout::new(DockNode::horizontal(
            DockNode::Tabs(DockTabs::new(
                "left",
                vec![DockTab::new("left-tab", "Left", "default")],
            )),
            DockNode::Tabs(DockTabs::new(
                "right",
                vec![DockTab::new("right-tab", "Right", "default")],
            )),
            500,
        ));

        assert!(resize_layout_at_path(&mut layout, &[], 20));
        let DockNode::Split { ratio, .. } = layout.root() else {
            panic!("layout should remain split");
        };
        assert_eq!(*ratio, 20);
    }

    #[test]
    fn legacy_default_split_ratio_is_normalized_to_equal() {
        let layout = DockLayout::new(DockNode::horizontal(
            DockNode::Tabs(DockTabs::new(
                "left",
                vec![DockTab::new("left-tab", "Left", "default")],
            )),
            DockNode::Tabs(DockTabs::new(
                "right",
                vec![DockTab::new("right-tab", "Right", "default")],
            )),
            680,
        ));

        let mut legacy = serde_json::to_value(&layout).expect("serialize current layout");
        assert_eq!(
            normalize_legacy_split_ratios(layout.clone()).root(),
            layout.root()
        );
        legacy["root"]["Split"]
            .as_object_mut()
            .expect("split object")
            .remove("id");
        let layout = normalize_legacy_split_ratios(
            serde_json::from_value(legacy).expect("deserialize legacy layout"),
        );
        let DockNode::Split { ratio, .. } = layout.root() else {
            panic!("layout should remain split");
        };
        assert_eq!(*ratio, 500);
    }

    #[test]
    fn status_messages_keep_only_actionable_failures_persistent() {
        assert!(status_is_actionable("Workspace save failed: disk full"));
        assert!(status_is_actionable(
            "Workspace persistence is read-only: lock is held"
        ));
        assert!(status_is_actionable("SSH profile not found: production"));
        assert!(!status_is_actionable("Added default terminal"));
        assert!(!status_is_actionable("Workspace autosaved"));
    }

    #[test]
    fn bulk_tab_close_candidates_preserve_active_and_pinned_tabs() {
        let tabs = DockTabs::new(
            "main",
            vec![
                DockTab::new("left", "Left", "default"),
                DockTab::new("active", "Active", "default"),
                DockTab::new("pinned", "Pinned", "default").pinned(true),
                DockTab::new("right", "Right", "default"),
            ],
        );

        let others = other_unpinned_tab_selections(&tabs, "active")
            .into_iter()
            .map(|selection| selection.tab_id().to_string())
            .collect::<Vec<_>>();
        assert_eq!(others, ["left", "right"]);

        let right = unpinned_tab_selections_right(&tabs, "active")
            .into_iter()
            .map(|selection| selection.tab_id().to_string())
            .collect::<Vec<_>>();
        assert_eq!(right, ["right"]);
    }

    #[test]
    fn selected_link_validation_allows_only_bounded_http_urls_without_credentials() {
        assert_eq!(
            validated_http_url(" https://example.com/docs?q=muxt ").as_deref(),
            Some("https://example.com/docs?q=muxt")
        );
        assert_eq!(
            validated_http_url("http://localhost:8080/").as_deref(),
            Some("http://localhost:8080/")
        );
        assert!(validated_http_url("javascript:alert(1)").is_none());
        assert!(validated_http_url("https://user@example.com/private").is_none());
        assert!(validated_http_url("https://example.com:invalid/").is_none());
        assert!(validated_http_url("https://example.com/a b").is_none());
        assert!(validated_http_url(&format!("https://example.com/{}", "x".repeat(2048))).is_none());
        assert_eq!(
            validated_mailto_url("mailto:user@example.com?subject=muxt").as_deref(),
            Some("mailto:user@example.com?subject=muxt")
        );
        assert!(validated_mailto_url("mailto:user@example.com?body=%0aattack").is_none());
        assert!(validated_mailto_url("file:///tmp/example").is_none());
    }

    #[test]
    fn file_link_validation_requires_an_existing_explicit_path() {
        let directory =
            std::env::temp_dir().join(format!("muxt-file-link-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("temporary directory is created");
        let file = directory.join("file name.txt");
        fs::write(&file, b"test").expect("test file is written");

        let url = validated_file_url("./file name.txt", Some(&directory))
            .expect("existing file should be accepted");
        assert!(url.starts_with("file://"));
        assert!(url.contains("file%20name.txt"));
        assert!(
            !url.contains("%3F/"),
            "verbatim paths must not leak into URLs: {url}"
        );
        assert_eq!(
            validated_file_url(&url, None).as_deref(),
            Some(url.as_str())
        );
        assert!(validated_file_url("./missing.txt", Some(&directory)).is_none());
        assert!(validated_file_url("javascript:alert(1)", Some(&directory)).is_none());

        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn snapshot_pruning_preserves_active_ownership() {
        let directory = tempfile::tempdir().expect("fixture");
        let path = directory.path().join("workspace-active.json");
        fs::write(&path, b"{}").expect("snapshot");
        let owner = acquire_workspace_lock(&path).expect("owner lock");
        prune_independent_window_snapshots(directory.path(), 0);
        assert!(path.exists(), "an active workspace must not be pruned");
        assert!(
            acquire_workspace_lock(&path).is_err(),
            "ownership must remain exclusive"
        );
        drop(owner);
        prune_independent_window_snapshots(directory.path(), 0);
        assert!(!path.exists(), "closed workspace can be pruned");
    }

    #[test]
    fn independent_window_snapshot_pruning_is_bounded() {
        let directory =
            std::env::temp_dir().join(format!("muxt-window-prune-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("temporary directory is created");
        for index in 0..5 {
            fs::write(directory.join(format!("workspace-{index}.json")), b"{}")
                .expect("snapshot is written");
        }
        fs::write(directory.join("unrelated.json"), b"{}").expect("unrelated file is written");

        prune_independent_window_snapshots(&directory, 2);

        let retained = fs::read_dir(&directory)
            .expect("directory is readable")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("workspace-") && name.ends_with(".json"))
            .count();
        assert_eq!(retained, 2);
        assert!(directory.join("unrelated.json").exists());
        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn quick_connect_and_queued_operations_cannot_switch_to_another_host_by_id() {
        let mut original = quick_connect_profile("user@host").expect("profile");
        let mut other = quick_connect_profile("user-host").expect("colliding profile");
        assert_eq!(original.id, other.id);
        assign_unique_profile_id(&mut other, std::slice::from_ref(&original));
        assert_ne!(original.id, other.id);

        let root = tempfile::tempdir().expect("fixture");
        let mut browser = SftpBrowserState::new(
            original.id.clone(),
            original.label.clone(),
            root.path().into(),
        )
        .expect("browser");
        browser.connection_args = original.native_sftp_args();
        assert!(browser.matches_profile(&original));
        original.host = "updated-host".into();
        assert!(!browser.matches_profile(&original));
    }

    #[test]
    fn quick_connect_inherits_ports_only_when_not_explicit() {
        for target in ["test-alias", "user@test-alias", "[::1]"] {
            let profile = quick_connect_profile(target).expect("implicit port");
            assert!(profile.inherit_ssh_port);
            assert!(!profile.command_args().iter().any(|arg| arg == "-p"));
            assert!(!profile.sftp_command_args().iter().any(|arg| arg == "-P"));
        }
        let explicit = quick_connect_profile("test-alias:22").expect("explicit port");
        assert!(!explicit.inherit_ssh_port);
        assert_eq!(explicit.command_args(), ["-p", "22", "--", "test-alias"]);
        assert!(quick_connect_profile("[::1]ignored").is_err());
    }

    #[test]
    fn quick_connect_parser_accepts_hosts_ports_and_ipv6_without_shell_strings() {
        let profile =
            quick_connect_profile("deploy@example.test:2222").expect("destination should be valid");
        assert_eq!(profile.user.as_deref(), Some("deploy"));
        assert_eq!(profile.host, "example.test");
        assert_eq!(profile.port, 2222);
        assert_eq!(
            profile.command_args(),
            ["-p", "2222", "--", "deploy@example.test"]
        );

        let ipv6 = quick_connect_profile("user@[2001:db8::1]:2200")
            .expect("IPv6 destination should be valid");
        assert_eq!(ipv6.host, "2001:db8::1");
        assert_eq!(ipv6.port, 2200);
        assert_eq!(
            ipv6.sftp_command_args(),
            ["-P", "2200", "--", "user@[2001:db8::1]"]
        );
        assert_eq!(
            ipv6.native_sftp_args(),
            ["-p", "2200", "--", "user@2001:db8::1"]
        );

        for invalid in [
            "-oProxyCommand=bad",
            "user name@host",
            "host:0",
            "user@@host",
        ] {
            assert!(quick_connect_profile(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn remote_output_classifier_surfaces_trust_authentication_and_disconnect_states() {
        assert!(matches!(
            classify_remote_output("The authenticity of host cannot be established"),
            Some((PaneLifecycle::RequiresAttention(_), _))
        ));
        assert!(matches!(
            classify_remote_output("Permission denied (publickey)."),
            Some((PaneLifecycle::Failed(_), _))
        ));
        assert!(matches!(
            classify_remote_output("Connection reset by peer"),
            Some((PaneLifecycle::Disconnected, _))
        ));
        assert!(classify_remote_output("Welcome to the remote host").is_none());
    }

    #[test]
    fn reconnect_policy_is_bounded_and_respects_exit_status() {
        let mut profile = quick_connect_profile("example.test").expect("profile should parse");
        profile.reconnect_policy = ReconnectPolicy::OnFailure;
        profile.reconnect_delay_ms = 500;
        profile.reconnect_max_attempts = 2;
        let shell = format!("ssh:{}", profile.id);
        assert_eq!(
            reconnect_delay_for(&shell, 1, 0, std::slice::from_ref(&profile)),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            reconnect_delay_for(&shell, 0, 0, std::slice::from_ref(&profile)),
            None
        );
        assert_eq!(reconnect_delay_for(&shell, 1, 2, &[profile]), None);
    }

    #[test]
    fn tmux_session_names_are_bounded_and_cannot_be_option_injections() {
        assert!(valid_tmux_session_name("project:editor"));
        assert!(valid_tmux_session_name("work_1"));
        assert!(!valid_tmux_session_name("-L"));
        assert!(!valid_tmux_session_name("two words"));
        assert!(!valid_tmux_session_name(""));
        assert!(!valid_tmux_session_name(&"x".repeat(129)));
    }

    #[test]
    fn project_directory_resolution_is_canonical_and_rejects_files() {
        let directory = std::env::temp_dir().join(format!(
            "muxt-project-directory-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary directory is created");
        let file = directory.join("file.txt");
        fs::write(&file, b"test").expect("test file is written");

        assert_eq!(
            resolve_project_directory(directory.to_string_lossy().as_ref())
                .expect("directory should resolve"),
            directory
                .canonicalize()
                .expect("directory should canonicalize")
        );
        assert!(resolve_project_directory(file.to_string_lossy().as_ref()).is_err());
        assert!(resolve_project_directory("").is_err());

        fs::remove_dir_all(directory).expect("temporary directory is removed");
    }

    #[test]
    fn named_workspace_ids_are_stable_safe_and_unique() {
        let existing = vec![NamedWorkspace {
            id: "project-alpha".into(),
            label: "Project Alpha".into(),
            last_opened_ms: 0,
        }];
        assert_eq!(
            unique_workspace_id("Project Alpha", &existing),
            "project-alpha-2"
        );
        assert_eq!(unique_workspace_id("日本語", &[]), "workspace");
        assert_eq!(unique_workspace_id("CON", &[]), "con-2");
        assert_eq!(unique_workspace_id("NUL", &[]), "nul-2");
        #[cfg(windows)]
        assert!(named_workspace_snapshot_path("AUX").is_err());
        assert!(named_workspace_snapshot_path("../escape").is_err());
    }

    #[test]
    fn keyboard_resize_targets_the_nearest_split_on_the_requested_axis() {
        let layout = DockLayout::new(DockNode::horizontal(
            DockNode::Tabs(DockTabs::new(
                "left",
                vec![DockTab::new("left-tab", "Left", "default")],
            )),
            DockNode::vertical(
                DockNode::Tabs(DockTabs::new(
                    "top",
                    vec![DockTab::new("top-tab", "Top", "default")],
                )),
                DockNode::Tabs(DockTabs::new(
                    "bottom",
                    vec![DockTab::new("bottom-tab", "Bottom", "default")],
                )),
                650,
            ),
            400,
        ));

        assert_eq!(
            nearest_split_for_stack(layout.root(), "bottom", DockAxis::Vertical, Vec::new()),
            Some((vec![true], 650))
        );
        assert_eq!(
            nearest_split_for_stack(layout.root(), "bottom", DockAxis::Horizontal, Vec::new()),
            Some((Vec::new(), 400))
        );
        assert_eq!(
            directional_stack_neighbor(layout.root(), "bottom", DockAxis::Vertical, false)
                .as_deref(),
            Some("top")
        );
        assert_eq!(
            directional_stack_neighbor(layout.root(), "bottom", DockAxis::Horizontal, false)
                .as_deref(),
            Some("left")
        );
        assert_eq!(
            directional_stack_neighbor(layout.root(), "left", DockAxis::Horizontal, true)
                .as_deref(),
            Some("top")
        );
        assert!(
            directional_stack_neighbor(layout.root(), "left", DockAxis::Horizontal, false)
                .is_none()
        );
    }

    #[test]
    fn balancing_panes_resets_every_nested_split() {
        let mut layout = DockLayout::new(DockNode::horizontal(
            DockNode::Tabs(DockTabs::new(
                "left",
                vec![DockTab::new("left-tab", "Left", "default")],
            )),
            DockNode::vertical(
                DockNode::Tabs(DockTabs::new(
                    "top",
                    vec![DockTab::new("top-tab", "Top", "default")],
                )),
                DockNode::Tabs(DockTabs::new(
                    "bottom",
                    vec![DockTab::new("bottom-tab", "Bottom", "default")],
                )),
                720,
            ),
            300,
        ));

        assert!(balance_layout_splits(&mut layout));
        let DockNode::Split { ratio, second, .. } = layout.root() else {
            panic!("root should remain split");
        };
        assert_eq!(*ratio, 500);
        let DockNode::Split { ratio, .. } = second.as_ref() else {
            panic!("nested node should remain split");
        };
        assert_eq!(*ratio, 500);
        assert!(!balance_layout_splits(&mut layout));
    }

    #[test]
    fn navigator_tab_index_lookup_supports_keyboard_equivalent_reordering() {
        let layout = DockLayout::new(DockNode::Tabs(DockTabs::new(
            "main",
            vec![
                DockTab::new("one", "One", "default"),
                DockTab::new("two", "Two", "default"),
                DockTab::new("three", "Three", "default"),
            ],
        )));
        assert_eq!(
            find_stack_tab_indices(layout.root(), "main", "three", "one"),
            Some((2, 0))
        );
        assert_eq!(
            find_stack_tab_indices(layout.root(), "missing", "three", "one"),
            None
        );
    }

    #[gpui::test]
    fn sftp_dual_panes_fit_the_dialog_at_multiple_window_sizes(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test workspace directory");
        let settings = AppSettings {
            default_profile: "muxt-missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test SFTP".into(), directory.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            browser.remote_path = RemotePath::parse("/home/test").expect("home");
            browser.entries = (0..60)
                .map(|index| sftp::SftpEntry {
                    name: format!("{index}-{}", "long-filename".repeat(20)),
                    permissions: "0644".into(),
                    size: 1024,
                    modified: "1754642761".into(),
                    directory: false,
                    symlink: false,
                })
                .collect();
            browser.local_entries = browser.entries.clone();
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(sftp_explorer::Side::Local, cx);
            workspace.sync_sftp_explorer(sftp_explorer::Side::Remote, cx);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        for (width, height) in [(1440.0, 900.0), (1024.0, 768.0), (800.0, 600.0)] {
            cx.simulate_resize(size(px(width), px(height)));
            let card = cx.debug_bounds("sftp-browser-card").expect("SFTP dialog");
            let remote = cx.debug_bounds("sftp-remote-list").expect("remote list");
            let local = cx.debug_bounds("sftp-local-list").expect("local list");
            assert!(card.left() >= px(0.0) && card.right() <= px(width));
            assert!(card.top() >= px(0.0) && card.bottom() <= px(height));
            assert!(local.left() >= card.left() && remote.right() <= card.right());
            assert!(local.right() < remote.left());
            assert_eq!(remote.size.width, local.size.width);
            assert!(remote.size.height > px(100.0) && local.size.height > px(100.0));
            assert!(remote.bottom() <= card.bottom() && local.bottom() <= card.bottom());
            for selector in [
                "guic-button-remote-go",
                "guic-button-remote-transfer",
                "guic-button-local-go",
                "guic-button-local-transfer",
            ] {
                let control = cx.debug_bounds(selector).expect("pane control");
                assert!(
                    control.right() <= card.right(),
                    "{selector} overflows at {width}: {control:?}, {card:?}"
                );
            }
        }
        workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
    }

    #[gpui::test]
    fn settings_and_information_dialogs_build_accessibility_trees(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..Default::default()
                },
                None,
                root.path().join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, _| {
            this.ssh_profiles = ["first", "second"]
                .into_iter()
                .map(|id| {
                    serde_json::from_value(serde_json::json!({
                        "id": id, "label": "Production application server",
                        "user": "operator", "host": "application-server-01.internal.example.com"
                    }))
                    .expect("profile")
                })
                .collect();
            this.settings.ssh_profiles = this.ssh_profiles.clone();
        });
        cx.update(|window, _| window.enable_a11y_for_testing());
        for dialog in [
            InfoDialog::Settings,
            InfoDialog::About,
            InfoDialog::Diagnostics,
            InfoDialog::KeyboardShortcuts,
        ] {
            workspace.update(cx, |this, cx| {
                this.info_dialog = Some(dialog);
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, _| {
                assert!(window.debug_a11y_tree_json().is_some());
            });
        }
        workspace.update(cx, |this, cx| {
            this.info_dialog = Some(InfoDialog::Settings);
            this.settings_query = "profiles".into();
            cx.notify();
        });
        cx.simulate_resize(size(px(1100.), px(800.)));
        let options = cx
            .debug_bounds("guic-button-profile-options-first")
            .expect("profile options");
        cx.simulate_click(options.center(), Modifiers::none());
        let mut previous_width = px(0.);
        for (width, height) in [
            (360.0, 640.0),
            (480.0, 360.0),
            (800.0, 600.0),
            (1440.0, 900.0),
        ] {
            cx.simulate_resize(size(px(width), px(height)));
            let card = cx.debug_bounds("settings-card").expect("settings card");
            assert!(card.size.width > previous_width);
            previous_width = card.size.width;
            assert_eq!(
                cx.debug_bounds("settings-nav-General").is_some(),
                width >= 800.
            );
            let footer = cx
                .debug_bounds("guic-button-settings-export")
                .expect("export button");
            assert!(footer.right() <= card.right() && footer.bottom() <= card.bottom());
            assert!(card.left() >= px(0.0) && card.right() <= px(width));
            assert!(card.top() >= px(0.0) && card.bottom() <= px(height));
            let summary = cx
                .debug_bounds("settings-profile-summary-first")
                .expect("profile summary");
            let edit = cx
                .debug_bounds("guic-button-settings-profile.edit-first-Edit")
                .expect("edit button");
            let delete = cx
                .debug_bounds("guic-button-settings-profile.delete-first-Delete")
                .expect("delete button");
            let next = cx
                .debug_bounds("settings-profile-summary-second")
                .expect("second profile");
            assert!(
                summary.size.width
                    >= cx
                        .debug_bounds("settings-results")
                        .expect("settings results")
                        .size
                        .width
                        * 0.8,
                "summary must use the dialog width"
            );
            assert!(summary.bottom() <= edit.top());
            assert!(delete.top() >= edit.top());
            assert!(delete.right() <= card.right() && delete.bottom() <= next.top());
        }
        workspace.update(cx, |this, _| this.terminate_all_sessions());
    }

    #[gpui::test]
    fn palette_traps_focus_and_outside_presses_dismiss_without_click_through(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..Default::default()
                },
                None,
                root.path().join("workspace.json"),
                cx,
            )
        });
        cx.simulate_resize(size(px(1000.0), px(800.0)));
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
        let input = cx
            .debug_bounds("guic-text-input-muxt-command-palette-search")
            .expect("palette input");
        cx.simulate_click(input.center(), Modifiers::none());
        for key in ["tab", "shift-tab", "tab"] {
            cx.simulate_keystrokes(key);
            cx.update(|window, cx| {
                assert!(
                    workspace
                        .read(cx)
                        .command_palette
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
            });
        }
        workspace.update(cx, |this, _| {
            let model = this.active_pane().expect("pane").model.clone();
            for _ in 0..200 {
                model.borrow_mut().write("palette scroll isolation\r\n");
            }
            assert_eq!(model.borrow().viewport_offset(), 0);
        });
        for position in [gpui::point(px(20.0), px(750.0)), input.center()] {
            cx.simulate_event(gpui::ScrollWheelEvent {
                position,
                delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 10.0)),
                modifiers: Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
            });
            workspace.update(cx, |this, _| {
                assert!(this.palette_open);
                assert_eq!(
                    this.active_pane()
                        .expect("pane")
                        .model
                        .borrow()
                        .viewport_offset(),
                    0,
                    "palette scroll events must not scroll the terminal"
                );
            });
        }
        // Reproduce refocusing after an external/programmatic focus change.
        cx.update(|window, cx| {
            workspace
                .read(cx)
                .active_pane()
                .expect("pane")
                .focus
                .clone()
                .focus(window, cx);
        });
        cx.simulate_click(input.center(), Modifiers::none());
        cx.update(|window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .command_palette
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
            );
            assert!(workspace.read(cx).palette_open);
        });
        cx.simulate_input("Split Right");
        cx.simulate_keystrokes("enter");
        workspace.update(cx, |this, _| {
            assert!(!this.palette_open);
            assert_eq!(
                this.panes.len(),
                2,
                "typing and Enter must activate the palette"
            );
        });
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
            cx.simulate_mouse_down(gpui::point(px(20.0), px(750.0)), button, Modifiers::none());
            workspace.update(cx, |this, _| {
                assert!(!this.palette_open);
                assert!(this.context_menu.is_none());
                assert!(
                    this.active_pane()
                        .expect("pane")
                        .model
                        .borrow()
                        .selection()
                        .is_none()
                );
            });
            cx.simulate_mouse_up(gpui::point(px(20.0), px(750.0)), button, Modifiers::none());
        }
        let toolbar = cx
            .debug_bounds("guic-button-toolbar-new-terminal")
            .expect("toolbar button");
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
        cx.simulate_click(toolbar.center(), Modifiers::none());
        workspace.update(cx, |this, _| {
            assert!(!this.palette_open);
            assert_eq!(this.panes.len(), 2);
            assert!(
                this.toolbar_menu.is_none(),
                "dismissal must not activate the toolbar beneath it"
            );
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn opening_palette_cancels_deferred_terminal_focus(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..AppSettings::default()
                },
                None,
                root.path().join("workspace.json"),
                cx,
            )
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.search_open = true;
                this.search_input
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
                assert!(this.dismiss_topmost_transient(window, cx));
                assert!(
                    this.active_pane().expect("pane").focus.is_focused(window),
                    "dismissal must restore shortcut routing before the next frame"
                );
                this.show_palette(window, cx);
                assert!(
                    this.command_palette
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            workspace.update(cx, |this, cx| {
                assert!(
                    this.command_palette
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
                this.terminate_all_sessions();
            })
        });
    }

    #[gpui::test]
    fn search_navigation_stays_in_the_field_and_preserves_terminal_space(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace");
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.status = SharedString::default();
                this.active_pane()
                    .expect("pane")
                    .model
                    .borrow_mut()
                    .write("qa-error qa-error qa-error");
                this.show_search(window, cx);
            });
        });
        cx.update(|window, cx| window.simulate_next_frame(cx));
        let area = cx.debug_bounds("workspace-terminal-area").expect("area");
        cx.simulate_input("qa-error");
        cx.simulate_keystrokes("shift-enter");
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert_eq!(this.search_index, 2);
            assert!(this.status.is_empty());
        });
        assert_eq!(cx.debug_bounds("workspace-terminal-area"), Some(area));
        cx.simulate_keystrokes("enter");
        workspace.update(cx, |this, _| assert_eq!(this.search_index, 0));
        let next = cx
            .debug_bounds("guic-button-terminal-search-next")
            .expect("next");
        cx.simulate_click(next.center(), Modifiers::none());
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.simulate_input("s");
        workspace.update(cx, |this, _| {
            assert_eq!(this.search_query, "qa-errors");
        });
        let selection = workspace.update(cx, |this, cx| {
            let model = this.active_pane().expect("pane").model.clone();
            model.borrow_mut().select_all();
            this.search_options.selection_only = true;
            this.update_search_query("qa-error", cx);
            this.move_search(1, cx);
            model.borrow().selection()
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(this.search_matches.len(), 3);
            this.move_search(1, cx);
            assert_eq!(
                this.active_pane().expect("pane").model.borrow().selection(),
                selection
            );
            this.search_options.selection_only = false;
        });
        cx.simulate_resize(size(px(320.), px(240.)));
        workspace.update(cx, |this, cx| {
            this.search_options.regex = true;
            this.update_search_query(&format!("({}", "long".repeat(128)), cx);
            this.refresh_search_matches(cx);
        });
        cx.run_until_parked();
        let surface = cx.debug_bounds("terminal-search-surface").expect("search");
        let result = cx
            .debug_bounds("terminal-search-result-count")
            .expect("invalid pattern");
        assert!(
            surface.left() >= px(0.) && surface.right() <= px(320.) && surface.bottom() <= px(240.),
            "{surface:?}"
        );
        assert!(surface.contains(&result.origin) && surface.contains(&result.bottom_right()));
        workspace.update(cx, |this, _| assert!(this.search_error.is_some()));
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            let this = workspace.read(cx);
            assert!(!this.search_open);
            assert!(this.active_pane().expect("pane").focus.is_focused(window));
        });
    }

    #[gpui::test]
    fn selected_tab_stays_reachable_after_overflow_and_resize(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace");
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                for _ in 0..7 {
                    this.add_terminal("missing-test-shell", window, cx);
                }
                this.panes.last_mut().expect("last tab").title = "Long title ".repeat(40).into();
            });
        });
        for width in [800., 360.] {
            cx.simulate_resize(size(px(width), px(360.)));
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            let close = cx
                .debug_bounds("compact-tab-close-main-terminal-8")
                .expect("active close");
            assert!(
                close.left() >= px(0.) && close.right() <= px(width),
                "{close:?}"
            );
        }
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.select_tab(&DockTabSelection::new("main", "terminal-1"), window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        let first = cx
            .debug_bounds("compact-tab-close-main-terminal-1")
            .expect("first close");
        assert!(first.left() >= px(0.) && first.right() <= px(360.));
    }

    #[gpui::test]
    fn pending_search_navigation_reveals_results_and_discards_old_queries(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..AppSettings::default()
                },
                None,
                root.path().join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, cx| {
            this.search_open = true;
            let model = this.active_pane().expect("pane").model.clone();
            model
                .borrow_mut()
                .write("needle first\r\nneedle second\r\nneedle third\r\n");
            for _ in 0..100 {
                model.borrow_mut().write("filler\r\n");
            }
            this.update_search_query("needle", cx);
            this.move_search(1, cx);
            assert!(this.search_pending);
            assert!(!this.status.contains("No terminal search matches"));
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert!(!this.search_pending);
            assert_eq!(this.search_matches.len(), 3);
            assert_eq!(this.search_index, 0);
            assert!(
                this.active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .viewport_offset()
                    > 0
            );
            this.update_search_query("needle", cx);
            this.move_search(-1, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(this.search_index, 2);
            this.update_search_query("needle", cx);
            this.move_search(1, cx);
            this.move_search(1, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(this.search_index, 1);
            this.update_search_query("needle", cx);
            this.move_search(1, cx);
            this.move_search(-1, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(this.search_index, 2);
            this.update_search_query("needle", cx);
            this.move_search(-1, cx);
            this.update_search_query("absent", cx);
            this.refresh_search_matches(cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert!(this.search_matches.is_empty());
            assert_eq!(this.search_navigation, None);
            assert!(!this.search_pending);
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.update_search_query("needle", cx);
                this.move_search(-1, cx);
                let old_worker = this.search_cancel.clone();
                this.add_terminal("missing-test-shell", window, cx);
                this.active_pane()
                    .expect("new pane")
                    .model
                    .borrow_mut()
                    .write("needle new pane");
                this.move_search(1, cx);
                assert!(old_worker.load(Ordering::Acquire));
            });
        });
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert_eq!(this.search_matches.len(), 1);
            assert_eq!(this.search_index, 0);
            assert_eq!(this.search_cache.pane_id, this.active_pane_id);
            assert!(!this.search_pending);
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn changing_search_query_invalidates_results_errors_and_workers(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..AppSettings::default()
                },
                None,
                root.path().join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, cx| {
            this.search_matches.push(TerminalSearchMatch {
                row: 0,
                start_column: 0,
                end_column: 3,
            });
            this.search_error = Some("Invalid pattern".into());
            let cancelled = this.search_cancel.clone();
            this.update_search_query("new query", cx);
            assert!(cancelled.load(Ordering::Acquire));
            assert!(this.search_matches.is_empty());
            assert!(this.search_error.is_none());
            assert!(this.search_deadline.is_some());
            this.search_error = Some("Invalid pattern".into());
            this.update_search_query("", cx);
            assert!(this.search_error.is_none());
            assert!(this.search_deadline.is_none());
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn default_clipboard_shortcuts_route_to_the_focused_terminal(cx: &mut TestAppContext) {
        use muxt_terminal::TerminalPosition;

        cx.update(guic::init);
        let root = tempfile::tempdir().expect("workspace");
        let settings = AppSettings {
            default_profile: "missing-clipboard-test-shell".into(),
            ..AppSettings::default()
        };
        cx.update(|cx| apply_workspace_key_bindings(&settings, cx));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, root.path().join("workspace.json"), cx)
        });
        cx.update(|window, cx| {
            workspace
                .read(cx)
                .active_pane()
                .expect("pane")
                .focus
                .clone()
                .focus(window, cx);
        });
        let (copy, paste) = if cfg!(target_os = "macos") {
            ("cmd-c", "cmd-v")
        } else if cfg!(target_os = "linux") {
            ("ctrl-shift-c", "ctrl-shift-v")
        } else {
            ("ctrl-c", "ctrl-v")
        };
        cx.run_until_parked();
        cx.update(|window, cx| {
            let pane = workspace.read(cx).active_pane().expect("pane");
            let copy_action = InvokeCommand {
                command: WorkspaceCommand::Copy.id().into(),
            };
            assert!(
                window
                    .bindings_for_action_in(&copy_action, &pane.focus)
                    .iter()
                    .all(|binding| {
                        binding.keystrokes()[0].modifiers() != &Modifiers::control()
                    }),
                "Ctrl+C must reach the terminal when nothing is selected"
            );
        });
        workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().expect("pane");
            let mut model = pane.model.borrow_mut();
            model.write("\x1b[2J\x1b[Hone\r\ntwo");
            model.set_selection(TerminalSelection::new(
                TerminalPosition { row: 0, column: 0 },
                TerminalPosition { row: 1, column: 2 },
            ));
            cx.notify();
        });
        #[cfg(target_os = "linux")]
        {
            cx.update(|_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("previous\nclipboard".into()));
            });
            cx.simulate_keystrokes("ctrl-c ctrl-v");
            workspace.update(cx, |workspace, cx| {
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("previous\nclipboard")
                );
                assert!(workspace.pending_confirmation.is_none());
            });
        }
        cx.simulate_keystrokes(copy);
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("one\ntwo")
            );
        });
        cx.simulate_keystrokes(paste);
        workspace.update(cx, |workspace, _| {
            assert!(matches!(&workspace.pending_confirmation,
                Some(PendingConfirmation::Paste { pane_id, text })
                    if pane_id == &workspace.active_pane_id && text == "one\ntwo"));
        });
    }

    #[gpui::test]
    fn reapplying_workspace_shortcuts_preserves_component_bindings(cx: &mut TestAppContext) {
        cx.update(|cx| {
            guic::init(cx);
            let component_count = cx.key_bindings().borrow().bindings().len();
            assert!(component_count > 0, "text input shortcuts are installed");
            let mut settings = AppSettings::default();
            apply_workspace_key_bindings(&settings, cx);
            settings
                .keymap
                .insert(WorkspaceCommand::NewWindow.id().into(), String::new());
            for _ in 0..3 {
                apply_workspace_key_bindings(&settings, cx);
            }
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            assert_eq!(
                keymap
                    .bindings()
                    .filter(|binding| !binding.action().as_any().is::<InvokeCommand>())
                    .count(),
                component_count,
            );
            assert_eq!(
                keymap.bindings().len(),
                component_count + configured_key_bindings(&settings).len()
            );
            assert!(
                !keymap.bindings().any(|binding| {
                    binding
                        .action()
                        .as_any()
                        .downcast_ref::<InvokeCommand>()
                        .is_some_and(|action| action.command == WorkspaceCommand::NewWindow.id())
                }),
                "removed shortcuts must not survive a settings reload"
            );
        });
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn closing_and_reopening_restores_workspace_and_releases_ownership(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test storage");
        let snapshot_path = directory.path().join("last-closed-workspace.json");
        let settings = AppSettings {
            default_profile: "missing-reopen-test-shell".into(),
            ..AppSettings::default()
        };
        let window = cx.update(|cx| {
            open_workspace_window(settings.clone(), None, snapshot_path.clone(), cx)
                .expect("initial window")
        });
        let workspace = cx.update(|cx| cx.global::<WorkspaceRegistry>().0[0].clone());
        window
            .update(cx, |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
                        assert_eq!(workspace.panes.len(), 2);
                        workspace.close_window(window, cx);
                    })
                    .expect("workspace is alive");
            })
            .expect("close initial window");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(
            workspace.upgrade().is_none(),
            "closed workspace is released"
        );
        let restored_path = cx.update(|cx| cx.global::<LastClosedWorkspace>().0.clone());
        assert_eq!(restored_path, snapshot_path);
        let lock = acquire_workspace_lock(&restored_path).expect("closed window releases its lock");
        drop(lock);
        let saved = read_workspace_snapshot_from(&restored_path).expect("saved workspace");
        assert_eq!(saved.panes.len(), 2);
        let reopened = cx.update(|cx| {
            open_workspace_window(settings, None, restored_path, cx).expect("reopened window")
        });
        cx.update(|cx| {
            let workspace = cx.global::<WorkspaceRegistry>().0[0]
                .upgrade()
                .expect("reopened workspace");
            let workspace = workspace.read(cx);
            assert_eq!(workspace.layout.root(), saved.layout.root());
            assert_eq!(workspace.active_stack_id, saved.active_stack_id);
            assert_eq!(workspace.active_pane_id, saved.active_pane_id);
            assert!(workspace.workspace_lock.is_some());
            assert_eq!(workspace.snapshot_path, snapshot_path);
            reopen_application(cx);
            assert_eq!(
                cx.windows().len(),
                1,
                "reopen must reuse an existing window"
            );
        });
        reopened
            .update(cx, |_, window, _| window.remove_window())
            .expect("cleanup");
    }

    #[gpui::test]
    fn quitting_checks_other_windows_before_exiting(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test storage");
        let first_path = directory.path().join("first.json");
        let second_path = directory.path().join("second.json");
        let valid_second = second_path.clone();
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..AppSettings::default()
        };
        let first = cx
            .add_window({
                let settings = settings.clone();
                move |_, cx| TerminalWorkspace::new(settings, None, first_path, cx)
            })
            .root(cx)
            .expect("first window");
        let second = cx
            .add_window(move |_, cx| TerminalWorkspace::new(settings, None, second_path, cx))
            .root(cx)
            .expect("second window");
        cx.update(|cx| {
            cx.default_global::<WorkspaceRegistry>().0 = vec![first.downgrade(), second.downgrade()]
        });
        let blocked = directory.path().join("not-a-directory");
        fs::write(&blocked, b"blocked").expect("blocked path");
        second.update(cx, |workspace, _| {
            workspace.snapshot_path = blocked.join("snapshot.json")
        });
        first.update(cx, |workspace, cx| {
            assert!(!workspace.persist_all_before_quit(cx));
            assert!(workspace.status.contains("another window"));
        });
        second.update(cx, |workspace, _| workspace.snapshot_path = valid_second);
        first.update(cx, |workspace, cx| {
            assert!(workspace.persist_all_before_quit(cx))
        });
    }

    #[gpui::test]
    fn toolbar_restores_zoom_and_keeps_the_terminal_visible_on_small_screens(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace");
        let settings = AppSettings {
            navigator_width: MAX_NAVIGATOR_WIDTH,
            default_profile: "missing-test-shell".into(),
            ..Default::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        cx.simulate_resize(size(px(1024.), px(600.)));
        let navigator = cx
            .debug_bounds("guic-button-toolbar-navigator")
            .expect("navigator");
        cx.simulate_click(navigator.center(), Modifiers::none());
        let original = cx.debug_bounds("session-navigator").expect("sidebar");
        let collapse = cx
            .debug_bounds("guic-button-navigator-collapse")
            .expect("collapse navigator");
        cx.simulate_click(collapse.center(), Modifiers::none());
        let expand = cx
            .debug_bounds("guic-button-navigator-expand")
            .expect("expand navigator");
        assert_eq!(expand.center().x, navigator.center().x);
        assert_eq!(collapse.center(), expand.center());
        cx.simulate_click(expand.center(), Modifiers::none());
        assert_eq!(cx.debug_bounds("session-navigator"), Some(original));
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.navigator_query = "no matching session".into();
                this.execute_command(WorkspaceCommand::TogglePaneZoom.id(), window, cx);
            });
        });
        assert!(cx.debug_bounds("navigator-empty").is_some());
        for width in [800., 600., 480., 320.] {
            cx.simulate_resize(size(px(width), px(300.)));
            let area = cx
                .debug_bounds("workspace-terminal-area")
                .expect("terminal");
            assert!(
                area.size.width >= px(150.) && area.right() <= px(width),
                "{area:?}"
            );
            let mut right = px(0.);
            for id in ["restore", "new-terminal", "split", "find", "more"] {
                let button = cx
                    .debug_bounds(&format!("guic-button-toolbar-{id}"))
                    .expect("control");
                assert!(
                    button.left() >= right && button.right() <= px(width),
                    "{id} at {width}: {button:?}"
                );
                right = button.right();
            }
        }
        let restore = cx
            .debug_bounds("guic-button-toolbar-restore")
            .expect("restore");
        cx.simulate_click(restore.center(), Modifiers::none());
        assert!(cx.debug_bounds("guic-button-toolbar-restore").is_none());
        cx.simulate_resize(size(px(1024.), px(600.)));
        assert_eq!(cx.debug_bounds("session-navigator"), Some(original));
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.execute_command(WorkspaceCommand::TogglePaneZoom.id(), window, cx);
                this.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
                assert!(!this.pane_zoomed);
                assert_eq!(this.panes.len(), 2);
                this.status = "Settings could not be loaded".into();
                this.autosave_deadline = Some(Instant::now());
                assert!(this.autosave_if_due());
                assert_eq!(this.status, "Settings could not be loaded");
            });
        });
        let dismiss = cx
            .debug_bounds("guic-button-status-dismiss")
            .expect("dismiss");
        cx.simulate_click(dismiss.center(), Modifiers::none());
        workspace.update(cx, |this, _| assert!(this.status.is_empty()));
    }

    #[cfg(windows)]
    #[gpui::test]
    fn compact_windows_menus_keep_nested_commands_reachable(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("workspace");
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..Default::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        cx.simulate_resize(size(px(360.), px(440.)));
        for id in [
            "guic-button-application-menu-0",
            "guic-menu-toolbar-ApplicationList-menu-item-1",
            "guic-menu-toolbar-Application(1)-menu-item-2",
            "guic-menu-toolbar-Application(1)-menu-item-0",
            "guic-menu-toolbar-Application(1)-menu-item-0",
            "guic-menu-toolbar-ApplicationList-menu-item-4",
            "guic-menu-toolbar-Application(4)-menu-item-1",
        ] {
            let item = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            assert!(item.left() >= px(0.) && item.right() <= px(360.));
            cx.simulate_click(item.center(), Modifiers::none());
        }
        workspace.update(cx, |this, _| {
            assert!(this.toolbar_menu.is_none());
            assert_eq!(this.panes.len(), 2);
        });
    }

    #[gpui::test]
    fn toolbar_menu_accepts_mouse_and_keyboard_activation(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test workspace directory");
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        let split = cx
            .debug_bounds("guic-button-toolbar-split")
            .expect("split button");
        cx.simulate_click(split.center(), Modifiers::none());
        let item = cx
            .debug_bounds("guic-menu-toolbar-Split-menu-item-0")
            .expect("split right item");
        cx.simulate_click(item.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.panes.len(), 2);
            assert!(workspace.toolbar_menu.is_none());
            assert!(matches!(workspace.layout.root(), DockNode::Split { .. }));
        });
        let split = cx
            .debug_bounds("guic-button-toolbar-split")
            .expect("split button");
        cx.simulate_click(split.center(), Modifiers::none());
        let _ = cx.debug_bounds("guic-menu-toolbar-Split-menu-item-0");
        cx.update_window(cx.window_handle(), |_, window, cx| {
            window.simulate_next_frame(cx)
        })
        .expect("toolbar menu should mount");
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.toolbar_menu_active, Some(0))
        });
        cx.simulate_keystrokes("enter");
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.panes.len(), 3);
            assert!(workspace.toolbar_menu.is_none());
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn windows_application_menus_open_navigate_and_execute(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test workspace directory");
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        for (index, selector) in [
            "guic-button-application-menu-0",
            "guic-button-application-menu-1",
            "guic-button-application-menu-2",
            "guic-button-application-menu-3",
            "guic-button-application-menu-4",
            "guic-button-application-menu-5",
            "guic-button-application-menu-6",
            "guic-button-application-menu-7",
        ]
        .into_iter()
        .enumerate()
        {
            let button = cx.debug_bounds(selector).expect("application menu button");
            cx.simulate_click(button.center(), Modifiers::none());
            assert!(cx.debug_bounds("toolbar-menu-surface").is_some());
            workspace.update(cx, |workspace, _| {
                assert_eq!(
                    workspace.toolbar_menu,
                    Some(ToolbarMenuKind::Application(index))
                );
            });
        }
        let file = cx
            .debug_bounds("guic-button-application-menu-1")
            .expect("File menu");
        cx.simulate_click(file.center(), Modifiers::none());
        let profiles = cx
            .debug_bounds("guic-menu-toolbar-Application(1)-menu-item-1")
            .expect("terminal profiles submenu");
        cx.simulate_click(profiles.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.application_submenu, Some(1))
        });
        let back = cx
            .debug_bounds("guic-menu-toolbar-Application(1)-menu-item-0")
            .expect("submenu back item");
        cx.simulate_click(back.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(workspace.application_submenu.is_none())
        });

        let terminal = cx
            .debug_bounds("guic-button-application-menu-4")
            .expect("Terminal menu");
        cx.simulate_click(terminal.center(), Modifiers::none());
        let split = cx
            .debug_bounds("guic-menu-toolbar-Application(4)-menu-item-0")
            .expect("Split Right command");
        cx.simulate_click(split.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.panes.len(), 2);
            assert!(workspace.toolbar_menu.is_none());
        });

        let terminal = cx
            .debug_bounds("guic-button-application-menu-4")
            .expect("Terminal menu");
        cx.simulate_click(terminal.center(), Modifiers::none());
        let _ = cx.debug_bounds("toolbar-menu-surface");
        cx.update_window(cx.window_handle(), |_, window, cx| {
            window.simulate_next_frame(cx)
        })
        .expect("menu frame");
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.panes.len(), 3);
            assert!(workspace.toolbar_menu.is_none());
        });

        let edit = cx
            .debug_bounds("guic-button-application-menu-2")
            .expect("Edit menu");
        cx.simulate_click(edit.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            let menus = application_menus(
                workspace.command_availability(),
                &workspace.settings,
                &workspace.shell_profiles,
                &workspace.ssh_profiles,
            );
            assert!(!in_window_menu_items(&menus[2].items)[0].is_activatable());
            assert_eq!(
                workspace.toolbar_menu,
                Some(ToolbarMenuKind::Application(2))
            );
        });
        cx.update_window(cx.window_handle(), |_, window, cx| {
            window.simulate_next_frame(cx)
        })
        .expect("menu focus frame");
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |workspace, _| assert!(workspace.toolbar_menu.is_none()));
        let edit = cx
            .debug_bounds("guic-button-application-menu-2")
            .expect("Edit menu");
        cx.simulate_click(edit.center(), Modifiers::none());
        let terminal = cx
            .debug_bounds("workspace-terminal-area")
            .expect("terminal area");
        cx.simulate_click(terminal.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| assert!(workspace.toolbar_menu.is_none()));
    }

    #[cfg(windows)]
    #[gpui::test]
    fn windows_workspace_title_centers_between_window_edges_or_hides(cx: &mut TestAppContext) {
        struct Caption(String);
        impl Render for Caption {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .w_full()
                    .h(px(32.0))
                    .child(div().flex_shrink_0().w(px(400.0)))
                    .child(windows_caption_drag(Some(self.0.clone())))
                    .child(div().flex_shrink_0().w(px(138.0)))
            }
        }
        let (caption, cx) = cx.add_window_view(|_, _| Caption(String::new()));
        for (width, name) in [
            (1280.0, "Development".into()),
            (1024.0, "Long workspace name ".repeat(6)),
        ] {
            caption.update(cx, |caption, cx| {
                caption.0 = name;
                cx.notify();
            });
            cx.simulate_resize(size(px(width), px(720.0)));
            let title = cx
                .debug_bounds("windows-caption-title")
                .expect("workspace title");
            assert!((title.center().x - px(width / 2.0)).abs() <= px(1.0));
            assert!(title.left() >= px(408.0));
            assert!(title.right() <= px(width - 146.0));
        }
        cx.simulate_resize(size(px(800.0), px(720.0)));
        assert!(cx.debug_bounds("windows-caption-title").is_none());
        assert!(cx.debug_bounds("windows-caption-drag").is_some());
    }

    #[cfg(windows)]
    #[gpui::test]
    fn windows_caption_spans_the_window_and_close_requests_confirmation(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("caption test directory");
        let settings = AppSettings {
            default_profile: "muxt-missing-caption-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        for width in [320.0, 480.0, 800.0, 1024.0, 1280.0] {
            cx.simulate_resize(size(px(width), px(720.0)));
            let bar = cx
                .debug_bounds("application-menubar")
                .expect("integrated caption");
            assert_eq!(bar.left(), px(0.0));
            assert_eq!(bar.top(), px(0.0));
            assert_eq!(bar.size.width, px(width));
            assert_eq!(bar.size.height, px(32.0));
            assert!(cx.debug_bounds("windows-caption-title").is_none());
            assert!(cx.debug_bounds("guic-button-application-menu-0").is_some());
            let drag = cx
                .debug_bounds("windows-caption-drag")
                .expect("native drag region");
            assert!(drag.size.width > px(40.0));
            let mut right = drag.right();
            for selector in [
                "windows-caption-minimize",
                "windows-caption-maximize",
                "windows-caption-close",
            ] {
                let control = cx.debug_bounds(selector).expect("caption control");
                assert_eq!(control.left(), right);
                assert_eq!(control.top(), bar.top());
                assert_eq!(control.size.width, px(46.0));
                right = control.right();
            }
            assert_eq!(right, bar.right());
            assert!(cx.debug_bounds("window-titlebar-drag").is_none());
        }
        let close = cx
            .debug_bounds("windows-caption-close")
            .expect("close control");
        cx.simulate_click(close.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(matches!(
                workspace.pending_confirmation,
                Some(PendingConfirmation::Command(WorkspaceCommand::CloseWindow))
            ));
        });
    }

    #[cfg(windows)]
    #[test]
    fn restored_windows_leave_room_for_native_decorations() {
        let visible = Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(1280.0), px(720.0)));
        let mut snapshot = WindowSnapshot {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            state: WindowSnapshotState::Windowed,
        };
        let restored = window_bounds_in_visible_area(snapshot, visible).expect("restored bounds");
        assert_eq!(
            restored.get_bounds().origin,
            gpui::point(px(32.0), px(32.0))
        );
        assert_eq!(restored.get_bounds().size, size(px(1216.0), px(656.0)));
        snapshot.x = i32::MAX;
        snapshot.y = i32::MIN;
        snapshot.width = 640;
        snapshot.height = 480;
        snapshot.state = WindowSnapshotState::Maximized;
        let restored = window_bounds_in_visible_area(snapshot, visible).expect("offscreen bounds");
        assert!(matches!(restored, WindowBounds::Maximized(_)));
        assert_eq!(
            restored.get_bounds().origin,
            gpui::point(px(608.0), px(32.0))
        );
    }

    #[cfg(unix)]
    #[gpui::test]
    fn workspace_preserves_output_when_process_exits_before_reader(cx: &mut TestAppContext) {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test workspace directory");
        let settings = AppSettings {
            default_profile: "muxt-missing-test-shell".into(),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let first_notification = AtomicBool::new(true);
        let mut session = LocalPtySession::spawn_command_with_args_and_notifier(
            "/bin/sh",
            [
                "-c",
                "stty -echo; printf 'final-output\\n'; read value; exit 7",
            ],
            80,
            24,
            move || {
                if first_notification.swap(false, Ordering::SeqCst) {
                    entered_tx.send(()).expect("notify test of paused reader");
                    release_rx
                        .lock()
                        .expect("reader gate")
                        .recv_timeout(Duration::from_secs(10))
                        .expect("test should release the reader");
                }
            },
        )
        .expect("test PTY should start");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader should pause after the first output chunk");
        session.write(b"continue\n").expect("let the child exit");
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.try_exit_code().is_none() {
            assert!(
                Instant::now() < deadline,
                "child should exit before reader resumes"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        workspace.update(cx, |workspace, cx| {
            workspace.panes[0].session = Some(session);
            workspace.refresh_output(cx);
            workspace.refresh_output(cx);
            assert!(
                workspace.panes[0].session.is_some(),
                "retain the pending reader"
            );
            assert!(
                !accessible_terminal_text(&workspace.panes[0].model.borrow())
                    .contains("process exited with status")
            );
        });
        release_tx.send(()).expect("resume the output reader");
        loop {
            let complete = workspace.update(cx, |workspace, cx| {
                workspace.refresh_output(cx);
                workspace.panes[0].session.is_none()
            });
            if complete {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "workspace should finish draining output"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        workspace.update(cx, |workspace, _| {
            let text = accessible_terminal_text(&workspace.panes[0].model.borrow());
            let output = text.find("final-output").expect("final output is retained");
            let exit = text
                .find("process exited with status 7")
                .expect("exit is reported");
            assert!(output < exit, "final output must precede the exit message");
        });
    }

    #[test]
    fn client_titlebar_is_only_needed_for_linux_client_decorations() {
        let client = gpui::Decorations::Client {
            tiling: Default::default(),
        };
        assert!(!needs_client_titlebar(gpui::Decorations::Server, false));
        assert!(!needs_client_titlebar(client, true));
        assert_eq!(
            needs_client_titlebar(client, false),
            cfg!(target_os = "linux")
        );
    }

    #[gpui::test]
    fn client_titlebar_close_uses_confirmation_and_native_chrome_has_no_duplicate_controls(
        cx: &mut TestAppContext,
    ) {
        struct HeaderHarness {
            workspace: Entity<TerminalWorkspace>,
            client: bool,
        }
        impl Render for HeaderHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.workspace.update(cx, |workspace, cx| {
                    workspace.render_header_with_chrome(self.client, window, cx)
                })
            }
        }
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("titlebar fixture");
        let (harness, cx) = cx.add_window_view(|_, cx| {
            let workspace = cx.new(|cx| {
                TerminalWorkspace::new(
                    AppSettings {
                        default_profile: "missing-titlebar-test-shell".into(),
                        ..Default::default()
                    },
                    None,
                    fixture.path().join("workspace.json"),
                    cx,
                )
            });
            HeaderHarness {
                workspace,
                client: true,
            }
        });
        let title = cx
            .debug_bounds("window-titlebar-drag")
            .expect("draggable title");
        let close = cx
            .debug_bounds("guic-button-window-close")
            .expect("close control");
        assert!(title.size.width > px(0.0));
        assert!(title.right() <= close.left());
        cx.simulate_resize(size(px(320.), px(300.)));
        let title = cx
            .debug_bounds("window-titlebar-drag")
            .expect("narrow title");
        let close = cx
            .debug_bounds("guic-button-window-close")
            .expect("narrow close");
        assert!(
            title.size.width > px(0.) && close.right() <= px(320.),
            "{title:?} {close:?}"
        );
        assert!(cx.debug_bounds("guic-button-window-minimize").is_some());
        assert!(cx.debug_bounds("guic-button-window-maximize").is_some());
        cx.simulate_click(close.center(), Modifiers::none());
        harness.update(cx, |harness, cx| {
            let workspace = harness.workspace.read(cx);
            assert!(matches!(
                workspace.pending_confirmation,
                Some(PendingConfirmation::Command(WorkspaceCommand::CloseWindow))
            ));
            assert!(workspace.workspace_lock.is_some());
            harness.client = false;
            cx.notify();
        });
        assert!(cx.debug_bounds("window-titlebar-drag").is_none());
        for control in [
            "guic-button-window-close",
            "guic-button-window-minimize",
            "guic-button-window-maximize",
        ] {
            assert!(cx.debug_bounds(control).is_none());
        }
        assert!(cx.debug_bounds("guic-button-toolbar-split").is_some());
    }

    #[gpui::test]
    fn workspace_commands_remain_interactive_in_a_real_test_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            guic::init(cx);
            cx.set_global(configured_theme(ThemePreference::Dark));
        });
        let snapshot = std::env::temp_dir().join(format!(
            "muxt-ui-test-{}-workspace.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&snapshot);
        let _ = fs::remove_file(snapshot.with_extension("lock"));
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx
            .add_window_view(|_, cx| TerminalWorkspace::new(settings, None, snapshot.clone(), cx));
        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            if let Some(focus) = workspace
                .read(cx)
                .active_pane()
                .map(|pane| pane.focus.clone())
            {
                window.focus(&focus, cx);
            }
        })
        .expect("workspace test window should accept focus");

        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal pane should render");
        cx.simulate_mouse_down(terminal.center(), MouseButton::Right, Modifiers::none());
        workspace.update(cx, |workspace, cx| {
            assert!(matches!(
                workspace.context_menu.as_ref().map(|menu| &menu.target),
                Some(WorkspaceContextTarget::Terminal(pane_id)) if pane_id == "terminal-1"
            ));
            workspace.context_menu = None;
            cx.notify();
        });
        let terminal_after_context_menu = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal pane should remain laid out after opening its context menu");
        assert_eq!(terminal.size, terminal_after_context_menu.size);

        let find = cx
            .debug_bounds("guic-button-toolbar-find")
            .expect("Find toolbar control should render");
        cx.simulate_click(find.center(), Modifiers::none());
        assert!(cx.debug_bounds("terminal-search-surface").is_some());
        cx.simulate_click(find.center(), Modifiers::none());
        assert!(cx.debug_bounds("terminal-search-surface").is_none());
        cx.simulate_click(find.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(workspace.search_open);
            workspace
                .active_pane()
                .expect("active pane")
                .model
                .borrow_mut()
                .write("search-regression search-regression");
        });
        let search = cx
            .debug_bounds("terminal-search-surface")
            .expect("search surface");
        let input = cx
            .debug_bounds("guic-text-input-terminal-history-search")
            .expect("search input");
        let close = cx
            .debug_bounds("guic-button-terminal-search-close")
            .expect("search close button");
        assert!((search.right() - find.right()).abs() <= px(1.0));
        assert!((search.top() - find.bottom() - px(4.0)).abs() <= px(1.0));
        assert!(input.size.width > px(120.0));
        assert!(search.contains(&input.origin) && search.contains(&input.bottom_right()));
        assert!(search.contains(&close.origin) && search.contains(&close.bottom_right()));
        cx.simulate_click(input.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| assert!(workspace.search_open));
        cx.simulate_input("search-regression");
        workspace.update(cx, |workspace, cx| {
            assert_eq!(workspace.search_query, "search-regression");
            workspace.refresh_search_matches(cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.search_matches.len(), 2);
        });
        cx.simulate_resize(size(px(480.0), px(360.0)));
        let search = cx
            .debug_bounds("terminal-search-surface")
            .expect("narrow search surface");
        let input = cx
            .debug_bounds("guic-text-input-terminal-history-search")
            .expect("narrow search input");
        let close = cx
            .debug_bounds("guic-button-terminal-search-close")
            .expect("narrow close button");
        assert!(input.size.width > px(120.0));
        assert!(search.left() >= px(0.0) && search.right() <= px(480.0));
        assert!(search.contains(&input.bottom_right()) && search.contains(&close.bottom_right()));
        cx.simulate_click(close.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| assert!(!workspace.search_open));
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .expect("terminal focus should be restored");
        cx.update_window(window, |_, window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .active_pane()
                    .expect("active pane")
                    .focus
                    .is_focused(window)
            );
            workspace.update(cx, |workspace, cx| {
                workspace.execute_command(WorkspaceCommand::ShowKeyboardShortcuts.id(), window, cx);
            });
        })
        .expect("shortcuts should open");
        let card = cx.debug_bounds("guic-dialog-card").expect("shortcuts card");
        let body = cx
            .debug_bounds("info-dialog-scroll")
            .expect("scrollable shortcuts");
        cx.update_window(window, |_, window, _| {
            assert!(card.top() >= px(0.0));
            assert!(card.bottom() <= window.viewport_size().height);
            assert!(body.size.height > px(0.0));
        })
        .expect("shortcuts should fit the window");
        let close = cx
            .debug_bounds("guic-button-Close")
            .expect("dialog close button");
        cx.simulate_click(close.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| assert!(workspace.info_dialog.is_none()));
        cx.simulate_resize(size(px(1024.0), px(768.0)));

        let find = cx
            .debug_bounds("guic-button-toolbar-find")
            .expect("Find toolbar control");
        cx.simulate_click(find.center(), Modifiers::none());
        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal pane");
        cx.simulate_click(terminal.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| assert!(!workspace.search_open));
        assert!(cx.debug_bounds("terminal-search-surface").is_none());

        for (selector, kind) in [
            (
                "guic-button-toolbar-new-terminal",
                ToolbarMenuKind::NewTerminal,
            ),
            ("guic-button-toolbar-split", ToolbarMenuKind::Split),
            ("guic-button-toolbar-more", ToolbarMenuKind::More),
        ] {
            cx.simulate_click(find.center(), Modifiers::none());
            workspace.update(cx, |workspace, _| assert!(workspace.search_open));
            let button = cx.debug_bounds(selector).expect("toolbar control");
            cx.simulate_click(button.center(), Modifiers::none());
            workspace.update(cx, |workspace, _| {
                assert!(!workspace.search_open);
                assert_eq!(workspace.toolbar_menu, Some(kind));
            });
            assert!(cx.debug_bounds("terminal-search-surface").is_none());
            let menu = cx
                .debug_bounds("toolbar-menu-surface")
                .expect("toolbar menu");
            if kind == ToolbarMenuKind::More {
                assert!((menu.right() - button.right()).abs() <= px(1.0));
            } else {
                assert!((menu.left() - button.left()).abs() <= px(1.0));
            }
            assert!((menu.top() - button.bottom() - px(4.0)).abs() <= px(1.0));
            cx.simulate_resize(size(px(800.0), px(600.0)));
            let resized_button = cx.debug_bounds(selector).expect("resized toolbar control");
            let resized_menu = cx
                .debug_bounds("toolbar-menu-surface")
                .expect("resized menu");
            if kind == ToolbarMenuKind::More {
                assert!((resized_menu.right() - resized_button.right()).abs() <= px(1.0));
            } else {
                assert!((resized_menu.left() - resized_button.left()).abs() <= px(1.0));
            }
            assert!((resized_menu.top() - resized_button.bottom() - px(4.0)).abs() <= px(1.0));
            cx.simulate_resize(size(px(1024.0), px(768.0)));
            cx.simulate_click(button.center(), Modifiers::none());
            workspace.update(cx, |workspace, _| assert!(workspace.toolbar_menu.is_none()));
        }

        let new_terminal = cx
            .debug_bounds("guic-button-toolbar-new-terminal")
            .expect("New terminal toolbar control");
        let split = cx
            .debug_bounds("guic-button-toolbar-split")
            .expect("Split control");
        cx.simulate_click(new_terminal.center(), Modifiers::none());
        cx.simulate_click(split.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.toolbar_menu, Some(ToolbarMenuKind::Split));
        });
        cx.simulate_click(find.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(workspace.toolbar_menu.is_none());
            assert!(workspace.search_open);
        });
        cx.simulate_click(terminal.center(), Modifiers::none());

        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.close_toolbar_menu(window, cx);
                assert_eq!(workspace.panes.len(), 1);
                assert!(matches!(
                    workspace.panes[0].lifecycle,
                    PaneLifecycle::Failed(_)
                ));
                workspace.execute_command(WorkspaceCommand::NewTerminal.id(), window, cx);
                assert_eq!(workspace.panes.len(), 2);
                workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
                assert_eq!(workspace.panes.len(), 3);
                assert!(matches!(workspace.layout.root(), DockNode::Split { .. }));
                let active_before_focus = workspace.active_pane_id.clone();
                workspace.execute_command(WorkspaceCommand::FocusPreviousPane.id(), window, cx);
                assert_ne!(workspace.active_pane_id, active_before_focus);
                workspace.execute_command(WorkspaceCommand::ResizePaneRight.id(), window, cx);
                workspace.save_workspace(cx);
                assert!(snapshot.is_file());
                workspace.execute_command(WorkspaceCommand::NewTerminal.id(), window, cx);
                assert_eq!(workspace.panes.len(), 4);
                workspace.restore_saved_workspace(cx);
                assert_eq!(workspace.panes.len(), 3);
                workspace.execute_command(WorkspaceCommand::ShowPalette.id(), window, cx);
                assert!(workspace.palette_open);
            });
        })
        .expect("workspace test window should remain available");
        let _ = cx.debug_bounds("muxt-command-palette");
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .expect("command palette should mount");
        cx.update(|window, _| window.enable_a11y_for_testing());
        cx.run_until_parked();
        let tree = cx.update(|window, _| {
            window
                .debug_a11y_tree_json()
                .expect("workspace palette accessibility tree")
        });
        let tree: serde_json::Value = serde_json::from_str(&tree).expect("accessibility JSON");
        let focus = tree["gpui_focus"].as_str().expect("palette search focus");
        assert_eq!(tree["nodes"][focus]["aria"]["role"], "TextInput");
        assert_eq!(tree["nodes"][focus]["aria"]["label"], "Command search");
        cx.update_window(window, |_, window, cx| {
            let palette = workspace.read(cx).command_palette.clone();
            assert!(palette.read(cx).focus_handle().is_focused(window));
            workspace.update(cx, |workspace, cx| {
                workspace.dismiss_palette(window, cx);
                assert!(!workspace.palette_open);
                workspace.terminate_all_sessions();
            });
        })
        .expect("workspace test window should remain available");
        let _ = fs::remove_file(snapshot);
        let _ = fs::remove_file(std::env::temp_dir().join(format!(
            "muxt-ui-test-{}-workspace.lock",
            std::process::id()
        )));
    }

    #[gpui::test]
    fn terminal_mouse_selection_and_context_copy_survive_repaints(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("test directory");
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
        });
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().expect("active pane");
            let mut model = pane.model.borrow_mut();
            *model = TerminalModel::new(model.columns(), model.rows());
            model.write("alpha beta gamma");
            cx.notify();
        });
        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal");
        let metrics = workspace.update(cx, |workspace, cx| {
            workspace
                .active_pane()
                .expect("active pane")
                .input_state
                .read(cx)
                .snapshot()
                .expect("input geometry")
                .metrics
        });
        let cell = |column| {
            metrics
                .bounds_for_position(muxt_terminal::TerminalPosition { row: 0, column })
                .center()
        };
        cx.simulate_mouse_down(cell(0), MouseButton::Left, Modifiers::none());
        // Force a new render between every stage of the gesture.
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.simulate_mouse_move(cell(4), MouseButton::Left, Modifiers::none());
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.simulate_mouse_move(cell(0), MouseButton::Left, Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selected_text()
                    .as_deref(),
                Some("a")
            );
        });
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.simulate_mouse_move(cell(4), MouseButton::Left, Modifiers::none());
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.simulate_mouse_up(cell(4), MouseButton::Left, Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selected_text()
                    .as_deref(),
                Some("alpha")
            );
        });
        cx.simulate_event(gpui::MouseDownEvent {
            position: cell(7),
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.simulate_event(gpui::MouseUpEvent {
            position: cell(7),
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        workspace.update(cx, |workspace, _| {
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selected_text()
                    .as_deref(),
                Some("beta")
            );
        });
        cx.simulate_mouse_down(cell(7), MouseButton::Right, Modifiers::none());
        let copy = cx
            .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-0")
            .expect("Copy menu item");
        cx.simulate_mouse_move(copy.center(), None, Modifiers::none());
        cx.simulate_click(copy.center(), Modifiers::none());
        workspace.update(cx, |workspace, cx| {
            assert!(workspace.context_menu.is_none());
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("beta")
            );
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selected_text()
                    .as_deref(),
                Some("beta")
            );
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .clipboard_paste_bytes(cx),
                Some(b"beta".to_vec())
            );
        });
        cx.simulate_mouse_down(cell(7), MouseButton::Right, Modifiers::none());
        let _ = cx.debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-0");
        cx.simulate_click(
            gpui::point(terminal.left() + px(20.0), terminal.bottom() - px(20.0)),
            Modifiers::none(),
        );
        workspace.update(cx, |workspace, _| {
            assert!(workspace.context_menu.is_none());
            assert_eq!(
                workspace
                    .active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selected_text()
                    .as_deref(),
                Some("beta")
            );
        });
    }

    #[gpui::test]
    fn context_menus_fit_at_window_edges_and_scroll_in_short_windows(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = tempfile::tempdir().expect("fixture");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..Default::default()
                },
                None,
                directory.path().join("workspace.json"),
                cx,
            )
        });
        cx.simulate_resize(size(px(900.0), px(740.0)));
        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal");
        let anchor = terminal.bottom_right() - gpui::point(px(2.0), px(2.0));
        cx.simulate_mouse_down(anchor, MouseButton::Right, Modifiers::none());
        let menu = cx.debug_bounds("menu-scroll").expect("terminal menu");
        assert!(menu.right() <= anchor.x && menu.bottom() <= anchor.y);
        assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
        cx.simulate_resize(size(px(480.0), px(280.0)));
        let menu = cx
            .debug_bounds("menu-scroll")
            .expect("resized terminal menu");
        assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
        assert!(menu.right() <= px(480.0) && menu.bottom() <= px(280.0));
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: menu.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-1000.0))),
            ..Default::default()
        });
        let last = cx
            .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-15")
            .expect("last row");
        assert!(menu.contains(&last.center()));
        let split = cx
            .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-13")
            .expect("split down");
        cx.simulate_click(split.center(), Modifiers::none());
        workspace.update(cx, |this, _| assert_eq!(this.panes.len(), 2));
        let stack = workspace.update(cx, |this, _| this.active_stack_id.clone());
        let close = cx
            .debug_bounds(&format!("compact-tab-close-{stack}-terminal-2"))
            .expect("lower tab");
        cx.simulate_mouse_down(close.center(), MouseButton::Right, Modifiers::none());
        let menu = cx.debug_bounds("menu-scroll").expect("tab menu");
        assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
        assert!(menu.right() <= px(480.0) && menu.bottom() <= px(280.0));
        let rename = cx
            .debug_bounds(&format!(
                "guic-menu-terminal-tab-context-{stack}-terminal-2-menu-item-1"
            ))
            .expect("rename");
        cx.simulate_click(rename.center(), Modifiers::none());
        workspace.update(cx, |this, _| {
            assert!(this.rename_open);
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn context_menu_returns_focus_to_the_target_pane(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory =
            std::env::temp_dir().join(format!("muxt-context-focus-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, directory.join("workspace.json"), cx)
        });
        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
            });
        })
        .expect("split should open");
        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("original pane should remain visible");
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .expect("split should mount");
        cx.run_until_parked();
        cx.simulate_mouse_down(terminal.center(), MouseButton::Right, Modifiers::none());
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .expect("context menu should mount");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, _| {
                assert_eq!(workspace.active_pane_id.as_ref(), "terminal-1");
                assert!(workspace.context_menu_focus.is_focused(window));
            });
        })
        .expect("context menu should receive focus");
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |workspace, _| assert!(workspace.context_menu.is_none()));
        let _ = cx.debug_bounds("terminal-pane-terminal-1");
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
            .expect("context menu dismissal should render");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            let workspace = workspace.read(cx);
            assert!(
                workspace
                    .active_pane()
                    .expect("active pane exists")
                    .focus
                    .is_focused(window)
            );
        })
        .expect("target pane should receive focus");
        let _ = fs::remove_dir_all(directory);
    }

    #[gpui::test]
    fn compact_layout_contract_holds_at_minimum_and_reference_sizes(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let snapshot = std::env::temp_dir().join(format!(
            "muxt-layout-test-{}-workspace.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&snapshot);
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };
        let (workspace, cx) = cx
            .add_window_view(|_, cx| TerminalWorkspace::new(settings, None, snapshot.clone(), cx));

        for (width, height) in [(1024.0, 640.0), (1280.0, 720.0), (2560.0, 1080.0)] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.run_until_parked();
            let header = cx
                .debug_bounds("workspace-header")
                .expect("workspace header should render");
            let terminal = cx
                .debug_bounds("workspace-terminal-area")
                .expect("terminal area should render");
            let pane = cx
                .debug_bounds("terminal-pane-terminal-1")
                .expect("terminal pane should render");
            assert_eq!(f32::from(header.size.height), 32.0);
            assert!(f32::from(header.size.width) <= width);
            let content_height = if cfg!(target_os = "windows") {
                let menubar = cx
                    .debug_bounds("application-menubar")
                    .expect("Windows menu bar");
                assert!(menubar.size.height <= px(40.0));
                assert!(menubar.bottom() <= header.top());
                height - f32::from(menubar.size.height)
            } else {
                height
            };
            assert!(f32::from(terminal.size.height) >= content_height * 0.9);
            assert!(
                f32::from(pane.size.height) >= f32::from(terminal.size.height) - 34.0,
                "terminal pane must receive the available height"
            );
            workspace.update(cx, |workspace, _| {
                assert!(
                    workspace.panes[0].model.borrow().rows() > 1,
                    "PTY must not collapse to a single row"
                );
            });

            let mut previous_right = 0.0_f32;
            for selector in [
                "guic-button-toolbar-new-terminal",
                "guic-button-toolbar-split",
                "guic-button-toolbar-find",
                "guic-button-toolbar-more",
            ] {
                let bounds = cx
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{selector} should render"));
                let left = f32::from(bounds.origin.x);
                let right = left + f32::from(bounds.size.width);
                assert!(left >= previous_right);
                assert!(right <= width);
                assert!((28.0..=32.0).contains(&f32::from(bounds.size.height)));
                previous_right = right;
            }
        }

        for theme in [
            ThemePreference::Light,
            ThemePreference::Dark,
            ThemePreference::HighContrastLight,
            ThemePreference::HighContrastDark,
        ] {
            cx.update(|window, cx| {
                cx.set_theme(configured_theme(theme));
                window.refresh();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("workspace-header").is_some());
            assert!(cx.debug_bounds("workspace-terminal-area").is_some());
        }

        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
            });
        })
        .expect("workspace test window should support splitting");
        cx.run_until_parked();
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.panes.len(), 2);
            for pane in &workspace.panes {
                assert!(pane.model.borrow().rows() > 1);
            }
        });
        for selector in ["terminal-pane-terminal-1", "terminal-pane-terminal-2"] {
            let pane = cx
                .debug_bounds(selector)
                .expect("each split terminal pane should render");
            assert!(f32::from(pane.size.height) > 100.0);
        }

        workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
        let _ = fs::remove_file(snapshot);
        let _ = fs::remove_file(std::env::temp_dir().join(format!(
            "muxt-layout-test-{}-workspace.lock",
            std::process::id()
        )));
    }

    #[gpui::test]
    fn live_tabs_move_between_windows_without_closing_either_workspace(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let test_id = std::process::id();
        let source_snapshot =
            std::env::temp_dir().join(format!("muxt-cross-window-test-{test_id}-source.json"));
        let destination_snapshot =
            std::env::temp_dir().join(format!("muxt-cross-window-test-{test_id}-destination.json"));
        for snapshot in [&source_snapshot, &destination_snapshot] {
            let _ = fs::remove_file(snapshot);
            let _ = fs::remove_file(snapshot.with_extension("lock"));
        }
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{test_id}"),
            ..AppSettings::default()
        };
        let missing_shell = settings.default_profile.clone();
        let source_window = cx.add_window({
            let settings = settings.clone();
            let snapshot = source_snapshot.clone();
            move |_, cx| TerminalWorkspace::new(settings, None, snapshot, cx)
        });
        let destination_window = cx.add_window({
            let snapshot = destination_snapshot.clone();
            move |_, cx| TerminalWorkspace::new(settings, None, snapshot, cx)
        });
        let source = source_window
            .root(cx)
            .expect("source workspace should have a root view");
        let destination = destination_window
            .root(cx)
            .expect("destination workspace should have a root view");

        source_window
            .update(cx, move |source, window, cx| {
                source.add_terminal(&missing_shell, window, cx);
            })
            .expect("source workspace should accept a second terminal");
        let (source_workspace, source_stack, source_tab) = source.read_with(cx, |source, _| {
            (
                source.workspace_drag_id,
                source.active_stack_id.clone(),
                source.active_pane_id.clone(),
            )
        });
        let destination_stack =
            destination.read_with(cx, |destination, _| destination.active_stack_id.clone());
        destination.update(cx, |destination, cx| {
            assert!(destination.accept_cross_window_tab(
                Some(source_workspace),
                &DockDragPayload {
                    source_dock_id: None,
                    source_window_id: None,
                    stack_id: source_stack,
                    tab_id: source_tab,
                },
                &DockDropTarget {
                    stack_id: destination_stack,
                    zone: DockDropZone::Center,
                    new_stack_id: SharedString::from("unused-cross-window-stack"),
                },
                cx,
            ));
        });

        source.read_with(cx, |source, _| {
            assert_eq!(source.panes.len(), 1);
            assert_eq!(source.layout.tab_count(), 1);
        });
        destination.read_with(cx, |destination, _| {
            assert_eq!(destination.panes.len(), 2);
            assert_eq!(destination.layout.tab_count(), 2);
        });
        source.update(cx, |source, _| source.terminate_all_sessions());
        destination.update(cx, |destination, _| destination.terminate_all_sessions());
        for snapshot in [source_snapshot, destination_snapshot] {
            let _ = fs::remove_file(&snapshot);
            let _ = fs::remove_file(snapshot.with_extension("lock"));
        }
    }

    #[gpui::test]
    fn workspace_surfaces_corrupted_snapshot_and_unwritable_storage(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let directory = std::env::temp_dir().join(format!(
            "muxt-workspace-failure-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary directory should be created");
        let corrupt_path = directory.join("corrupt.json");
        fs::write(&corrupt_path, b"not valid JSON").expect("corrupt snapshot should be written");
        let blocked_parent = directory.join("not-a-directory");
        fs::write(&blocked_parent, b"occupied").expect("blocking file should be written");
        let unwritable_path = blocked_parent.join("workspace.json");
        let settings = AppSettings {
            default_profile: format!("muxt-missing-shell-{}", std::process::id()),
            ..AppSettings::default()
        };

        let corrupt_window = cx.add_window({
            let settings = settings.clone();
            move |_, cx| TerminalWorkspace::new(settings, None, corrupt_path, cx)
        });
        let unwritable_window =
            cx.add_window(move |_, cx| TerminalWorkspace::new(settings, None, unwritable_path, cx));
        let corrupt = corrupt_window
            .root(cx)
            .expect("corrupt workspace should still create a window");
        let unwritable = unwritable_window
            .root(cx)
            .expect("unwritable workspace should still create a window");

        corrupt.read_with(cx, |workspace, _| {
            assert!(workspace.status.contains("restore failed"));
            assert!(
                workspace.workspace_lock.is_none(),
                "failed restore must not overwrite its source"
            );
            assert_eq!(workspace.panes.len(), 1);
        });
        unwritable.read_with(cx, |workspace, _| {
            assert!(workspace.status.contains("read-only"));
            assert!(workspace.workspace_lock.is_none());
        });

        fs::remove_dir_all(directory).expect("temporary directory should be removed");
    }
}
