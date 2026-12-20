//! On-demand local explorer. Terminal surfaces remain unchanged while it is closed.
#[cfg(test)]
use super::bindings::{apply_workspace_key_bindings, configured_key_bindings};
use super::local_files::{self as files, Conflict, Directory, Operation, Progress, Sort};
use super::menus::anchored_context_menu;
use super::sftp_transfers::format_bytes;
use super::workspace_storage::{
    atomic_replace_workspace_file, configured_startup_directory, current_working_directory,
    settings_path,
};
use super::*;
use gpui::{ScrollStrategy, StyledImage as _, UniformListScrollHandle, uniform_list};
use notify::Watcher as _;

struct Pane {
    directory: Directory,
    path: Entity<TextInput>,
    filter: Entity<TextInput>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    loading: bool,
    search_cancel: Arc<AtomicBool>,
    searching: bool,
    sequence: u64,
    error: Option<String>,
    watcher: Option<notify::RecommendedWatcher>,
    dirty: Arc<AtomicBool>,
}
impl Pane {
    fn new(side: usize, cx: &mut Context<TerminalWorkspace>) -> Self {
        Self {
            directory: Directory::default(),
            path: path_field(side, "", cx),
            filter: cx.new(|cx| {
                TextInput::search(format!("files-filter-{side}"), cx)
                    .placeholder("Filter this folder…")
                    .accessible_label("Filter filenames")
                    .size(ComponentSize::Small)
                    .full_width(true)
                    .on_change(move |value, window, cx| {
                        dispatch("filter", &format!("{side}:{value}"), window, cx)
                    })
            }),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            loading: false,
            search_cancel: Arc::new(AtomicBool::new(false)),
            searching: false,
            sequence: 0,
            error: None,
            watcher: None,
            dirty: Arc::new(AtomicBool::new(false)),
        }
    }
}
#[derive(Clone)]
enum Prompt {
    Create(bool),
    Rename(PathBuf),
    BatchRename(Vec<PathBuf>),
    Trash(Vec<PathBuf>),
}
struct UndoBatch {
    label: String,
    steps: Vec<super::local_history::UndoStep>,
}
struct Job {
    operation: Operation,
    progress: Arc<Progress>,
    running: bool,
    result: Option<String>,
    started: Instant,
}
#[derive(Clone)]
struct LocalDrag {
    paths: Arc<Vec<PathBuf>>,
    native: Arc<Vec<(PathBuf, bool)>>,
}
impl Render for LocalDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_2()
            .bg(cx.theme().background())
            .border_1()
            .border_color(cx.theme().border())
            .child(format!("Move {} items", self.paths.len()))
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    bookmarks: Vec<PathBuf>,
    hidden: bool,
    dual: bool,
}
pub struct LocalUi {
    panes: [Pane; 2],
    active: usize,
    hidden: bool,
    dual: bool,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    clipboard_marker: Option<String>,
    conflict: Conflict,
    job: Option<Job>,
    log: VecDeque<String>,
    undo: VecDeque<UndoBatch>,
    prompt: Option<Prompt>,
    name: Entity<TextInput>,
    preview: Option<String>,
    preview_image: Option<Arc<gpui::Image>>,
    preview_sequence: u64,
    bookmarks: Vec<PathBuf>,
    preferences_loaded: bool,
    menu: Option<(usize, Point<Pixels>)>,
    menu_focus: FocusHandle,
}
impl LocalUi {
    pub fn new(cx: &mut Context<TerminalWorkspace>) -> Self {
        Self {
            panes: [Pane::new(0, cx), Pane::new(1, cx)],
            active: 0,
            hidden: false,
            dual: false,
            clipboard: None,
            clipboard_marker: None,
            conflict: Conflict::Stop,
            job: None,
            log: VecDeque::new(),
            undo: VecDeque::new(),
            prompt: None,
            name: cx.new(|cx| {
                TextInput::new("local-file-name", cx)
                    .accessible_label("File or folder name")
                    .full_width(true)
            }),
            preview: None,
            preview_image: None,
            preview_sequence: 0,
            bookmarks: Vec::new(),
            preferences_loaded: false,
            menu: None,
            menu_focus: cx.focus_handle(),
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.running)
    }
}
/// Cheap visual eligibility check; filesystem validation still runs in the worker.
fn valid_folder_drop(paths: &[PathBuf], destination: &Path) -> bool {
    !paths.is_empty()
        && paths.iter().all(|path| !destination.starts_with(path))
        && paths.iter().any(|path| path.parent() != Some(destination))
}

fn path_field(side: usize, value: &str, cx: &mut Context<TerminalWorkspace>) -> Entity<TextInput> {
    cx.new(|cx| {
        TextInput::new(format!("files-path-{side}"), cx)
            .value(value)
            .placeholder("Directory path")
            .accessible_label("Directory path")
            .size(ComponentSize::Small)
            .full_width(true)
    })
}
fn dispatch(action: &str, target: &str, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(ApplySetting {
            operation: format!("local.{action}"),
            target: target.into(),
        }),
        cx,
    );
}
fn button(
    id: &str,
    label: impl Into<SharedString>,
    action: &str,
    target: &str,
    disabled: bool,
) -> Button {
    let label = label.into();
    let accessible_label: SharedString = match action {
        "back" => "Back to previous folder".into(),
        "forward" => "Forward to next folder".into(),
        "up" => "Parent folder".into(),
        "bookmark" => "Toggle saved place".into(),
        "close" => "Close preview".into(),
        _ => label.clone(),
    };
    let action = action.to_owned();
    let target = target.to_owned();
    Button::new(label)
        .accessible_label(accessible_label)
        .id(id.to_owned())
        .secondary()
        .size(ComponentSize::Small)
        .disabled(disabled)
        .on_click(move |_, window, cx| dispatch(&action, &target, window, cx))
}
fn preferences_path() -> anyhow::Result<PathBuf> {
    Ok(settings_path()?.with_file_name("file-explorer.json"))
}

impl TerminalWorkspace {
    fn read_local_clipboard(&mut self, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        if item.as_ref().and_then(|i| i.metadata()) == self.local_ui.clipboard_marker.as_ref()
            && self.local_ui.clipboard_marker.is_some()
        {
            return;
        }
        self.local_ui.clipboard = None;
        self.local_ui.clipboard_marker = None;
        if let Some(item) = item {
            let paths: Vec<_> = item
                .entries()
                .iter()
                .filter_map(|entry| match entry {
                    gpui::ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                    _ => None,
                })
                .flatten()
                .cloned()
                .collect();
            if !paths.is_empty() {
                self.local_ui.clipboard = Some((paths, false));
            }
        }
    }
    pub(super) fn route_local_command(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.info_dialog != Some(InfoDialog::LocalFiles) {
            return false;
        }
        if self.local_ui.prompt.is_some() {
            return true;
        }
        let side = self.local_ui.active;
        let action = match WorkspaceCommand::from_id(command) {
            Some(WorkspaceCommand::Copy) => "copy_path",
            Some(WorkspaceCommand::Paste) => "paste",
            Some(WorkspaceCommand::NewTerminal) => "terminal",
            Some(WorkspaceCommand::Search) => {
                self.local_ui.panes[side]
                    .filter
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
                return true;
            }
            Some(WorkspaceCommand::SelectAll) => {
                let pane = &mut self.local_ui.panes[side];
                pane.directory.selected = pane
                    .directory
                    .visible(self.local_ui.hidden)
                    .iter()
                    .map(|e| e.path.clone())
                    .collect();
                cx.notify();
                return true;
            }
            Some(WorkspaceCommand::ClearSelection) => {
                self.local_ui.panes[side].directory.selected.clear();
                cx.notify();
                return true;
            }
            _ => return false,
        };
        self.apply_local_action(&format!("local.{action}"), &side.to_string(), window, cx)
    }
    pub(super) fn open_local_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.info_dialog = Some(InfoDialog::LocalFiles);
        self.read_local_clipboard(cx);
        if self.local_ui.panes[0].directory.path.as_os_str().is_empty() {
            let path = self
                .local_terminal_directory()
                .or_else(platform_home_directory)
                .or_else(current_working_directory)
                .unwrap_or_default();
            self.load_local_directory(0, path.clone(), None, cx);
            self.load_local_directory(1, path, None, cx);
        }
        if !self.local_ui.preferences_loaded {
            self.local_ui.preferences_loaded = true;
            let task = cx.background_executor().spawn(async {
                let path = preferences_path()?;
                if !path.exists() {
                    return Ok(Preferences::default());
                }
                let prefs: Preferences = serde_json::from_slice(&storage::read_bounded(&path)?)?;
                anyhow::ensure!(prefs.bookmarks.len() <= 64, "Too many saved places");
                Ok::<_, anyhow::Error>(prefs)
            });
            cx.spawn(async move |this, cx| {
                let prefs = task.await;
                let _ = this.update(cx, |this, cx| {
                    match prefs {
                        Ok(prefs) => {
                            this.local_ui.bookmarks = prefs.bookmarks;
                            this.local_ui.hidden = prefs.hidden;
                            this.local_ui.dual = prefs.dual;
                        }
                        Err(e) => this
                            .local_ui
                            .log
                            .push_back(format!("Cannot load places: {e}")),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.local_ui.panes[self.local_ui.active]
            .focus
            .focus(window, cx);
        cx.notify();
    }
    fn local_terminal_directory(&self) -> Option<PathBuf> {
        self.active_pane()
            .filter(|p| {
                !p.shell.starts_with("ssh:")
                    && !p.shell.starts_with("sftp:")
                    && !p.shell.starts_with("tmux:")
            })
            .and_then(|pane| {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if !pane.shell.starts_with("tmux-new:")
                    && !pane.shell.starts_with("task:")
                    && let Some(path) = pane.session.as_ref().and_then(shell::live_shell_directory)
                {
                    return Some(path);
                }
                pane.working_directory.clone()
            })
            .or_else(|| configured_startup_directory(&self.settings))
    }
    fn save_local_preferences(&self, cx: &mut Context<Self>) {
        let prefs = Preferences {
            bookmarks: self.local_ui.bookmarks.clone(),
            hidden: self.local_ui.hidden,
            dual: self.local_ui.dual,
        };
        let task = cx.background_executor().spawn(async move {
            let path = preferences_path()?;
            let bytes = serde_json::to_vec_pretty(&prefs)?;
            atomic_replace_workspace_file(&path, &bytes, |f, data| {
                f.write_all(data)?;
                f.sync_all()
            })
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.local_ui
                        .log
                        .push_back(format!("Cannot save places: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn load_local_directory(
        &mut self,
        side: usize,
        path: PathBuf,
        history: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let pane = &mut self.local_ui.panes[side];
        pane.search_cancel.store(true, Ordering::Release);
        pane.searching = false;
        pane.sequence = pane.sequence.wrapping_add(1);
        let sequence = pane.sequence;
        pane.loading = true;
        pane.error = None;
        let task = cx
            .background_executor()
            .spawn(async move { files::list(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let pane = &mut this.local_ui.panes[side];
                if sequence != pane.sequence {
                    return;
                }
                pane.loading = false;
                match result {
                    Ok((path, entries)) => {
                        let changed = path != pane.directory.path;
                        pane.directory.commit(path.clone(), entries, history);
                        let visible = pane.directory.visible(this.local_ui.hidden);
                        pane.directory.retain_visible(&visible);
                        // Preserve the canonical path for I/O and simplify only safe display paths.
                        pane.path =
                            path_field(side, &dunce::simplified(&path).to_string_lossy(), cx);
                        if changed {
                            pane.scroll.scroll_to_item(0, ScrollStrategy::Top);
                            let dirty = pane.dirty.clone();
                            pane.watcher = notify::recommended_watcher(
                                move |event: notify::Result<notify::Event>| {
                                    if event.is_err()
                                        || event.is_ok_and(|e| {
                                            !matches!(e.kind, notify::EventKind::Access(_))
                                        })
                                    {
                                        dirty.store(true, Ordering::Release);
                                    }
                                },
                            )
                            .ok();
                            if let Some(watcher) = pane.watcher.as_mut() {
                                if let Err(error) =
                                    watcher.watch(&path, notify::RecursiveMode::NonRecursive)
                                {
                                    pane.error = Some(format!(
                                        "Live updates unavailable: {error}. Use Refresh."
                                    ));
                                    pane.watcher = None;
                                }
                            } else {
                                pane.error = Some("Live updates unavailable. Use Refresh.".into());
                            }
                        }
                    }
                    Err(e) => {
                        pane.error = Some(e.to_string());
                        pane.path = path_field(
                            side,
                            &dunce::simplified(&pane.directory.path).to_string_lossy(),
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
    pub(super) fn poll_local_files(&mut self, cx: &mut Context<Self>) {
        if self.info_dialog != Some(InfoDialog::LocalFiles) {
            return;
        }
        for side in 0..2 {
            let pane = &self.local_ui.panes[side];
            if !pane.loading
                && !pane.searching
                && !self.local_ui.busy()
                && pane.dirty.swap(false, Ordering::AcqRel)
            {
                self.load_local_directory(side, pane.directory.path.clone(), None, cx);
            }
        }
        if self.local_ui.busy() {
            cx.notify();
        }
    }
    fn run_local_job(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.local_ui.busy() {
            return;
        }
        let undoing = matches!(&operation, Operation::Undo(_));
        if matches!(&operation, Operation::Trash(_)) {
            self.local_ui.undo.clear();
        }
        let label = operation.label().to_owned();
        let progress = Arc::new(Progress::default());
        self.local_ui.job = Some(Job {
            operation: operation.clone(),
            progress: progress.clone(),
            running: true,
            result: None,
            started: Instant::now(),
        });
        let task = cx.background_executor().spawn(async move {
            let result = operation.run(&progress);
            let remaining = match &operation {
                Operation::Transfer {
                    sources,
                    moving: true,
                    ..
                } => Some((
                    sources.clone(),
                    sources
                        .iter()
                        .filter(|p| fs::symlink_metadata(p).is_ok())
                        .cloned()
                        .collect::<Vec<_>>(),
                )),
                _ => None,
            };
            let undo = progress.take_undo();
            (result, remaining, undo)
        });
        cx.spawn(async move |this, cx| {
            let (result, remaining, undo) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some((sources, remaining)) = remaining
                    && this
                        .local_ui
                        .clipboard
                        .as_ref()
                        .is_some_and(|(paths, moving)| *moving && paths == &sources)
                {
                    this.local_ui.clipboard = (!remaining.is_empty()).then_some((remaining, true));
                }
                if !undo.is_empty() {
                    this.local_ui.undo.push_back(UndoBatch {
                        label: if undoing {
                            "remaining operation".into()
                        } else {
                            label
                        },
                        steps: undo,
                    });
                    while this.local_ui.undo.len() > 20
                        || this
                            .local_ui
                            .undo
                            .iter()
                            .map(|batch| batch.steps.len())
                            .sum::<usize>()
                            > 4096
                    {
                        this.local_ui.undo.pop_front();
                    }
                }
                let message = result.unwrap_or_else(|e| format!("Operation stopped: {e:#}"));
                if let Some(job) = &mut this.local_ui.job {
                    job.running = false;
                    job.result = Some(message.clone());
                }
                this.local_ui.log.push_front(message);
                this.local_ui.log.truncate(20);
                for side in 0..2 {
                    let path = this.local_ui.panes[side].directory.path.clone();
                    if !path.as_os_str().is_empty() {
                        this.load_local_directory(side, path, None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn search_local_tree(&mut self, side: usize, cx: &mut Context<Self>) {
        let pane = &mut self.local_ui.panes[side];
        pane.search_cancel.store(true, Ordering::Release);
        pane.search_cancel = Arc::new(AtomicBool::new(false));
        let cancel = pane.search_cancel.clone();
        let root = pane.directory.path.clone();
        let query = pane.directory.filter.clone();
        if query.trim().is_empty() {
            pane.error = Some("Enter a filter before searching subfolders.".into());
            return;
        }
        pane.sequence = pane.sequence.wrapping_add(1);
        let sequence = pane.sequence;
        pane.loading = true;
        pane.searching = true;
        pane.error = None;
        let hidden = self.local_ui.hidden;
        let task = cx
            .background_executor()
            .spawn(async move { files::search(&root, &query, hidden, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let pane = &mut this.local_ui.panes[side];
                if pane.sequence != sequence {
                    return;
                }
                pane.loading = false;
                match result {
                    Ok(entries) => {
                        pane.directory.replace_entries(entries);
                        pane.directory.selected.clear();
                        pane.directory.cursor = None;
                        pane.searching = true;
                        pane.error = Some(
                            "Search results include subfolders. Refresh to return to this folder."
                                .into(),
                        );
                        pane.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    Err(error) => pane.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn insert_local_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = (|| -> anyhow::Result<PaneInput> {
            let pane = self
                .active_pane()
                .ok_or_else(|| anyhow::anyhow!("No terminal selected"))?;
            let profile = self
                .shell_profiles
                .iter()
                .find(|p| {
                    if pane.shell.as_ref() == "default" {
                        p.is_default()
                    } else {
                        p.id() == &pane.shell
                    }
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("Choose a local shell terminal before inserting paths")
                })?;
            let shell = profile
                .command()
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let text = files::shell_paths(&paths, shell)?;
            Ok(PaneInput {
                pane_id: pane.id.clone(),
                bytes: pane.model.borrow().paste_bytes(&text),
            })
        })();
        match result {
            Ok(payload) => {
                self.info_dialog = None;
                self.write_input(&payload, cx);
                self.focus_active_terminal_next_frame(window, cx);
            }
            Err(error) => self.local_ui.panes[self.local_ui.active].error = Some(error.to_string()),
        }
    }
    fn local_preview(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.local_ui.preview_sequence = self.local_ui.preview_sequence.wrapping_add(1);
        let sequence = self.local_ui.preview_sequence;
        self.local_ui.preview = Some("Loading preview…".into());
        self.local_ui.preview_image = None;
        let task = cx.background_executor().spawn(async move {
            let mut text = files::preview(&path).unwrap_or_else(|e| e.to_string());
            let image = match files::image_preview(&path) {
                Ok(Some((png, width, height))) => {
                    text.push_str(&format!("\n{width} × {height} pixels"));
                    Some(Arc::new(gpui::Image::from_bytes(
                        gpui::ImageFormat::Png,
                        png,
                    )))
                }
                Ok(None) => None,
                Err(error) => {
                    text.push_str(&format!("\nImage preview unavailable: {error}"));
                    None
                }
            };
            (text, image)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.local_ui.preview_sequence == sequence {
                    this.local_ui.preview = Some(result.0);
                    this.local_ui.preview_image = result.1;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn local_prompt(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_ui.busy() {
            return;
        }
        let value = match &prompt {
            Prompt::BatchRename(_) => "{name}",
            Prompt::Rename(path) => path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
            _ => "",
        };
        self.local_ui.name = cx.new(|cx| {
            TextInput::new("local-file-name", cx)
                .value(value)
                .on_change(|_, window, cx| dispatch("pattern_changed", "", window, cx))
                .accessible_label("File or folder name")
                .full_width(true)
        });
        let trash = matches!(prompt, Prompt::Trash(_));
        self.local_ui.prompt = Some(prompt);
        let focus = if trash {
            self.local_ui.menu_focus.clone()
        } else {
            self.local_ui.name.read(cx).focus_handle(cx)
        };
        focus.focus(window, cx);
        cx.on_next_frame(window, move |this, window, cx| {
            if this.local_ui.prompt.is_some() {
                focus.focus(window, cx);
            }
        });
        cx.notify();
    }
    pub(super) fn dismiss_local_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_ui.menu.take().is_some() || self.local_ui.prompt.take().is_some() {
            self.local_ui.panes[self.local_ui.active]
                .focus
                .focus(window, cx);
        } else if self.local_ui.preview.take().is_some() {
            self.local_ui.preview_image = None;
            self.local_ui.preview_sequence = self.local_ui.preview_sequence.wrapping_add(1);
        } else {
            self.info_dialog = None;
            self.focus_active_terminal_next_frame(window, cx);
        }
        cx.notify();
    }
    pub(super) fn apply_local_action(
        &mut self,
        action: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = action.strip_prefix("local.") else {
            return false;
        };
        if self.info_dialog != Some(InfoDialog::LocalFiles) {
            return true;
        }
        if self.local_ui.prompt.is_some()
            && !matches!(
                action,
                "confirm" | "cancel_prompt" | "close" | "pattern_changed"
            )
        {
            return true;
        }
        let (side, value) = target.split_once(':').map_or((target, ""), |p| p);
        let side = side
            .parse::<usize>()
            .ok()
            .filter(|s| *s < 2)
            .unwrap_or(self.local_ui.active);
        self.local_ui.active = side;
        self.local_ui.menu = None;
        let directory = &self.local_ui.panes[side].directory;
        let path = directory.path.clone();
        let selected: Vec<_> = directory
            .visible(self.local_ui.hidden)
            .iter()
            .filter(|entry| directory.selected.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect();
        let writable = !self.local_ui.busy()
            && !self.local_ui.panes[side].loading
            && !path.as_os_str().is_empty();
        match action {
            "pattern_changed" => {}
            "return_terminal" => {
                self.local_ui.preview = None;
                self.local_ui.preview_image = None;
                self.local_ui.preview_sequence = self.local_ui.preview_sequence.wrapping_add(1);
                self.info_dialog = None;
                self.focus_active_terminal_next_frame(window, cx);
            }
            "close" => self.dismiss_local_files(window, cx),
            "dual" => {
                self.local_ui.dual = !self.local_ui.dual;
                if !self.local_ui.dual {
                    self.local_ui.active = 0;
                }
                self.save_local_preferences(cx);
            }
            "hidden" => {
                self.local_ui.hidden = !self.local_ui.hidden;
                for pane in &mut self.local_ui.panes {
                    let visible = pane.directory.visible(self.local_ui.hidden);
                    pane.directory.retain_visible(&visible);
                }
                self.save_local_preferences(cx);
            }
            "filter" => {
                let pane = &mut self.local_ui.panes[side];
                pane.directory.filter = value.into();
                let visible = pane.directory.visible(self.local_ui.hidden);
                pane.directory.retain_visible(&visible);
                pane.scroll.scroll_to_item(0, ScrollStrategy::Top);
                // A recursive result set only contains matches for its original query.
                // Return to the folder before applying a different filename filter.
                if pane.searching {
                    self.load_local_directory(side, path, None, cx);
                }
            }
            "sort" => {
                let sort = match value {
                    "size" => Sort::Size,
                    "modified" => Sort::Modified,
                    "kind" => Sort::Kind,
                    _ => Sort::Name,
                };
                let directory = &mut self.local_ui.panes[side].directory;
                directory.descending = directory.sort == sort && !directory.descending;
                directory.sort = sort;
            }
            "go" => {
                let value = self.local_ui.panes[side]
                    .path
                    .read(cx)
                    .current_value()
                    .to_owned();
                let entered = PathBuf::from(&value);
                let entered = if value == "~" {
                    platform_home_directory().unwrap_or(entered)
                } else if entered.is_absolute() {
                    entered
                } else {
                    path.join(entered)
                };
                self.load_local_directory(side, entered, None, cx);
                self.local_ui.panes[side].focus.focus(window, cx);
            }
            "search_tree" => self.search_local_tree(side, cx),
            "cancel_search" => {
                self.local_ui.panes[side]
                    .search_cancel
                    .store(true, Ordering::Release);
            }
            "insert_paths" => {
                let paths = if selected.is_empty() {
                    vec![path]
                } else {
                    selected
                };
                self.insert_local_paths(paths, window, cx);
            }
            "refresh" => self.load_local_directory(side, path, None, cx),
            "up" => {
                if let Some(parent) = path.parent() {
                    self.load_local_directory(side, parent.into(), None, cx);
                }
            }
            "home" => {
                if let Some(home) = platform_home_directory() {
                    self.load_local_directory(side, home, None, cx);
                }
            }
            "back" | "forward" => {
                if let Some((path, index)) = directory.history(action == "forward") {
                    self.load_local_directory(side, path, Some(index), cx);
                }
            }
            "terminal_folder" => {
                if let Some(path) = self.local_terminal_directory() {
                    self.load_local_directory(side, path, None, cx);
                }
            }
            "open" if !self.local_ui.panes[side].loading && selected.len() == 1 => {
                let chosen = &selected[0];
                if directory
                    .entries
                    .iter()
                    .any(|e| &e.path == chosen && e.directory)
                {
                    self.load_local_directory(side, chosen.clone(), None, cx);
                } else {
                    cx.open_with_system(chosen);
                }
            }
            "open_system" => {
                for path in selected.iter().take(16) {
                    cx.open_with_system(path);
                }
            }
            "preview" => {
                if let Some(path) = selected.first() {
                    self.local_preview(path.clone(), cx);
                }
            }
            "copy_path" => {
                let paths = if selected.is_empty() {
                    vec![path]
                } else {
                    selected
                };
                cx.write_to_clipboard(ClipboardItem::new_string(
                    paths
                        .iter()
                        .map(|p| p.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("\n"),
                ));
            }
            "copy" | "cut" if !selected.is_empty() => {
                static CLIPBOARD_SEQUENCE: AtomicU64 = AtomicU64::new(1);
                let marker = format!(
                    "muxt-files:{}:{}",
                    std::process::id(),
                    CLIPBOARD_SEQUENCE.fetch_add(1, Ordering::Relaxed)
                );
                let text = selected
                    .iter()
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(
                    text,
                    marker.clone(),
                ));
                self.local_ui.clipboard_marker = Some(marker);
                self.local_ui.clipboard = Some((selected, action == "cut"));
            }
            "paste" if writable => {
                self.read_local_clipboard(cx);
                if let Some((sources, moving)) = self.local_ui.clipboard.clone() {
                    self.run_local_job(
                        Operation::Transfer {
                            sources,
                            destination: path,
                            moving,
                            conflict: self.local_ui.conflict,
                        },
                        cx,
                    );
                }
            }
            "copy_other" | "move_other"
                if writable && self.local_ui.dual && !selected.is_empty() =>
            {
                let destination = self.local_ui.panes[1 - side].directory.path.clone();
                self.run_local_job(
                    Operation::Transfer {
                        sources: selected,
                        destination,
                        moving: action == "move_other",
                        conflict: self.local_ui.conflict,
                    },
                    cx,
                );
            }
            "conflict" => self.local_ui.conflict = self.local_ui.conflict.next(),
            "mkdir" | "new_file" if writable => {
                self.local_prompt(Prompt::Create(action == "mkdir"), window, cx)
            }
            "rename" if writable && !selected.is_empty() => self.local_prompt(
                if selected.len() == 1 {
                    Prompt::Rename(selected[0].clone())
                } else {
                    Prompt::BatchRename(selected)
                },
                window,
                cx,
            ),
            "trash" if writable && !selected.is_empty() => {
                self.local_prompt(Prompt::Trash(selected), window, cx)
            }
            "confirm" if writable => {
                if let Some(prompt) = self.local_ui.prompt.take() {
                    let name = self.local_ui.name.read(cx).current_value().to_owned();
                    let operation = match prompt {
                        Prompt::Create(directory) => Operation::Create {
                            parent: path,
                            name,
                            directory,
                        },
                        Prompt::Rename(from) => Operation::Rename { from, name },
                        Prompt::BatchRename(sources) => Operation::BatchRename {
                            sources,
                            pattern: name,
                        },
                        Prompt::Trash(paths) => Operation::Trash(paths),
                    };
                    self.run_local_job(operation, cx);
                    self.local_ui.panes[side].focus.focus(window, cx);
                }
            }
            "cancel_prompt" => {
                self.local_ui.prompt = None;
                self.local_ui.panes[side].focus.focus(window, cx);
            }
            "undo" if !self.local_ui.busy() => {
                if let Some(batch) = self.local_ui.undo.pop_back() {
                    self.run_local_job(Operation::Undo(batch.steps), cx);
                }
            }
            "cancel" => {
                if let Some(job) = &self.local_ui.job {
                    job.progress.cancel.store(true, Ordering::Release);
                }
            }
            "bookmark" => {
                if let Some(i) = self.local_ui.bookmarks.iter().position(|p| p == &path) {
                    self.local_ui.bookmarks.remove(i);
                } else if self.local_ui.bookmarks.len() < 64 && !path.as_os_str().is_empty() {
                    self.local_ui.bookmarks.push(path);
                }
                self.save_local_preferences(cx);
            }
            "place" => {
                if let Ok(index) = value.parse::<usize>()
                    && let Some(path) = self.local_ui.bookmarks.get(index)
                {
                    self.load_local_directory(side, path.clone(), None, cx);
                }
            }
            "ancestor" => {
                if let Ok(index) = value.parse::<usize>()
                    && let Some(ancestor) = path.ancestors().nth(index)
                {
                    self.load_local_directory(side, ancestor.into(), None, cx);
                }
            }
            #[cfg(unix)]
            "root" => {
                self.load_local_directory(side, PathBuf::from("/"), None, cx);
            }
            #[cfg(windows)]
            "root" if !value.is_empty() => {
                self.load_local_directory(side, PathBuf::from(value), None, cx);
            }
            "terminal" if !path.as_os_str().is_empty() => {
                let target = if selected.len() == 1
                    && directory
                        .entries
                        .iter()
                        .any(|e| e.path == selected[0] && e.directory)
                {
                    selected[0].clone()
                } else {
                    path
                };
                if self.panes.len() < 16 {
                    let profile = self.settings.default_profile.clone();
                    self.info_dialog = None;
                    self.add_terminal_in_directory(&profile, Some(target), window, cx);
                } else {
                    self.local_ui.panes[side].error =
                        Some("Close a terminal first (16-pane limit).".into());
                }
            }
            _ => {}
        }
        if !matches!(
            action,
            "filter"
                | "mkdir"
                | "new_file"
                | "rename"
                | "trash"
                | "terminal"
                | "insert_paths"
                | "close"
                | "return_terminal"
        ) && self.local_ui.prompt.is_none()
        {
            self.local_ui.panes[self.local_ui.active]
                .focus
                .focus(window, cx);
        }
        cx.notify();
        true
    }
    fn local_key(
        &mut self,
        side: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let primary = mods.platform || mods.control;
        if self.local_ui.prompt.is_some() {
            return;
        }
        if key == "l" && primary {
            self.local_ui.panes[side]
                .path
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "enter"
            && self.local_ui.panes[side]
                .path
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            self.apply_local_action("local.go", &side.to_string(), window, cx);
            cx.stop_propagation();
            return;
        }
        if !self.local_ui.panes[side].focus.is_focused(window) {
            return;
        }
        let entries = self.local_ui.panes[side]
            .directory
            .visible(self.local_ui.hidden);
        let action = match key {
            "up" | "down" | "home" | "end" | "pageup" | "pagedown"
                if !entries.is_empty() && !mods.alt =>
            {
                let pane = &mut self.local_ui.panes[side];
                let current = pane
                    .directory
                    .cursor
                    .as_ref()
                    .and_then(|p| entries.iter().position(|e| &e.path == p));
                let index = match key {
                    "home" => 0,
                    "end" => entries.len() - 1,
                    "up" => current.unwrap_or(1).saturating_sub(1),
                    "pageup" => current.unwrap_or(20).saturating_sub(20),
                    "pagedown" => (current.unwrap_or(0) + 20).min(entries.len() - 1),
                    _ => current.map_or(0, |i| (i + 1).min(entries.len() - 1)),
                };
                pane.directory
                    .select(&entries[index].path, &entries, mods.shift, false);
                pane.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                ""
            }
            "a" if primary => {
                self.local_ui.panes[side].directory.selected =
                    entries.iter().map(|e| e.path.clone()).collect();
                ""
            }
            "c" if primary && mods.shift => "copy_path",
            "c" if primary => "copy",
            "x" if primary => "cut",
            "v" if primary => "paste",
            "z" if primary && !mods.shift => "undo",
            "f" if primary => {
                self.local_ui.panes[side]
                    .filter
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
                ""
            }
            "n" if primary && mods.shift => "mkdir",
            "." if primary => "hidden",
            "left" if mods.alt => "back",
            "right" if mods.alt => "forward",
            "up" if mods.alt => "up",
            "enter" => "open",
            "space" => "preview",
            "backspace" => "up",
            "delete" => "trash",
            "f2" => "rename",
            "f5" => "refresh",
            _ => return,
        };
        if !action.is_empty() {
            self.apply_local_action(&format!("local.{action}"), &side.to_string(), window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn drop_local_files(
        &mut self,
        side: usize,
        sources: Vec<PathBuf>,
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.local_ui.prompt.is_some()
            || self.local_ui.panes[side].loading
            || self.local_ui.busy()
        {
            return;
        }
        self.local_ui.active = side;
        self.run_local_job(
            Operation::Drop {
                sources,
                destination,
                conflict: self.local_ui.conflict,
            },
            cx,
        );
    }
    fn render_local_pane(&self, side: usize, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.local_ui.panes[side];
        let theme = cx.theme().clone();
        let target = side.to_string();
        let entries = pane.directory.visible(self.local_ui.hidden);
        let count = entries.len();
        let selected = Arc::new(pane.directory.selected.clone());
        let sizes = entries
            .iter()
            .filter(|e| selected.contains(&e.path) && !e.directory)
            .fold(0u64, |sum, e| sum.saturating_add(e.size));
        let toolbar = div()
            .flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .p_1()
            .child(
                button(
                    &format!("files-back-{side}"),
                    "←",
                    "back",
                    &target,
                    pane.directory.history(false).is_none(),
                )
                .tooltip("Back · Alt+Left"),
            )
            .child(
                button(
                    &format!("files-forward-{side}"),
                    "→",
                    "forward",
                    &target,
                    pane.directory.history(true).is_none(),
                )
                .tooltip("Forward · Alt+Right"),
            )
            .child(
                button(
                    &format!("files-up-{side}"),
                    "↑",
                    "up",
                    &target,
                    pane.directory.path.parent().is_none(),
                )
                .tooltip("Parent folder"),
            )
            .child(button(
                &format!("files-refresh-{side}"),
                "Refresh",
                "refresh",
                &target,
                pane.loading,
            ))
            .child(
                button(
                    &format!("files-bookmark-{side}"),
                    if self.local_ui.bookmarks.contains(&pane.directory.path) {
                        "★"
                    } else {
                        "☆"
                    },
                    "bookmark",
                    &target,
                    pane.loading,
                )
                .tooltip("Toggle saved place"),
            )
            .child(div().flex_1())
            .child(button(
                &format!("files-shell-{side}"),
                "Terminal here",
                "terminal",
                &target,
                pane.loading,
            ));
        let address = div()
            .flex()
            .gap_1()
            .px_1()
            .pb_1()
            .items_center()
            .child(div().flex_1().min_w_0().child(pane.path.clone()))
            .child(button(
                &format!("files-go-{side}"),
                "Go",
                "go",
                &target,
                false,
            ));
        let mut breadcrumbs = div()
            .id(format!("files-breadcrumbs-{side}"))
            .flex_shrink_0()
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .pb_1();
        for (index, ancestor) in pane
            .directory
            .path
            .ancestors()
            .enumerate()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let label = dunce::simplified(ancestor)
                .file_name()
                .unwrap_or(dunce::simplified(ancestor).as_os_str())
                .to_string_lossy()
                .into_owned();
            breadcrumbs = breadcrumbs.child(button(
                &format!("files-ancestor-{side}-{index}"),
                label,
                "ancestor",
                &format!("{side}:{index}"),
                false,
            ));
        }
        let mut headers = div()
            .h(px(27.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(theme.muted());
        for (key, label, width) in [
            ("name", "Name", 0.0),
            ("size", "Size", 85.0),
            ("kind", "Kind", 65.0),
            ("modified", "Modified", 135.0),
        ] {
            let sort = match key {
                "size" => Sort::Size,
                "kind" => Sort::Kind,
                "modified" => Sort::Modified,
                _ => Sort::Name,
            };
            let label = format!(
                "{label}{}",
                if pane.directory.sort == sort {
                    if pane.directory.descending {
                        " ↓"
                    } else {
                        " ↑"
                    }
                } else {
                    ""
                }
            );
            let mut col = div().min_w_0();
            if width == 0.0 {
                col = col.flex_1();
            } else {
                col = col.w(px(width)).flex_shrink_0();
            }
            headers = headers.child(col.child(button(
                &format!("files-sort-{side}-{key}"),
                label,
                "sort",
                &format!("{side}:{key}"),
                false,
            )));
        }
        let drop_enabled = !pane.loading && !self.local_ui.busy() && self.local_ui.prompt.is_none();
        let weak = cx.entity().downgrade();
        let row_entries = entries.clone();
        let selection = selected.clone();
        let selected_paths = Arc::new(selected.iter().cloned().collect::<Vec<_>>());
        let selected_native = Arc::new(
            entries
                .iter()
                .filter(|e| selected.contains(&e.path))
                .map(|e| (e.path.clone(), e.directory))
                .collect::<Vec<_>>(),
        );
        let rows = uniform_list(format!("files-rows-{side}"), count, move |range, _, _| {
            range
                .map(|index| {
                    let entry = &row_entries[index];
                    let path = entry.path.clone();
                    let menu_path = path.clone();
                    let weak_click = weak.clone();
                    let weak_menu = weak.clone();
                    let is_selected = selection.contains(&path);
                    let payload = if is_selected {
                        LocalDrag {
                            paths: selected_paths.clone(),
                            native: selected_native.clone(),
                        }
                    } else {
                        LocalDrag {
                            paths: Arc::new(vec![path.clone()]),
                            native: Arc::new(vec![(path.clone(), entry.directory)]),
                        }
                    };
                    let modified = entry
                        .modified
                        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                        .map(|d| super::sftp_explorer::modified_label(&d.as_secs().to_string()))
                        .unwrap_or_else(|| "—".into());
                    let icon = if entry.link {
                        "↗"
                    } else if entry.directory {
                        "▸"
                    } else {
                        "·"
                    };
                    let kind = if entry.link {
                        "Link"
                    } else if entry.directory {
                        "Folder"
                    } else {
                        "File"
                    };
                    let mut row = div()
                        .id(format!("files-row-{side}-{index}"))
                        .debug_selector(move || format!("files-row-{side}-{index}"))
                        .h(px(26.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .bg(if is_selected {
                            theme.primary().opacity(0.2)
                        } else {
                            theme.background()
                        })
                        .hover(|style| style.bg(theme.muted()))
                        .cursor_pointer()
                        .accessibility(
                            AccessibilityProps::new(Role::Row)
                                .label(entry.name.clone())
                                .selected(is_selected),
                        )
                        .child(div().flex_1().min_w_0().px_2().truncate().child(format!(
                            "{icon}  {}{}",
                            entry.name.escape_debug(),
                            if entry.readonly { "  [read only]" } else { "" }
                        )))
                        .child(div().w(px(85.0)).flex_shrink_0().text_right().px_2().child(
                            if entry.directory {
                                "—".into()
                            } else {
                                format_bytes(entry.size)
                            },
                        ))
                        .child(
                            div()
                                .w(px(65.0))
                                .flex_shrink_0()
                                .px_2()
                                .text_color(theme.muted_foreground())
                                .child(kind),
                        )
                        .child(
                            div()
                                .w(px(135.0))
                                .flex_shrink_0()
                                .px_2()
                                .text_color(theme.muted_foreground())
                                .child(modified),
                        )
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            let _ = weak_click.update(cx, |this, cx| {
                                if this.local_ui.prompt.is_some() {
                                    return;
                                }
                                this.local_ui.active = side;
                                this.local_ui.menu = None;
                                let pane = &mut this.local_ui.panes[side];
                                let entries = pane.directory.visible(this.local_ui.hidden);
                                pane.directory.select(
                                    &path,
                                    &entries,
                                    event.modifiers.shift,
                                    event.modifiers.platform || event.modifiers.control,
                                );
                                pane.focus.focus(window, cx);
                                if event.click_count == 2 {
                                    this.apply_local_action(
                                        "local.open",
                                        &side.to_string(),
                                        window,
                                        cx,
                                    );
                                }
                                cx.notify();
                            });
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            let _ = weak_menu.update(cx, |this, cx| {
                                let pane = &mut this.local_ui.panes[side];
                                if !pane.directory.selected.contains(&menu_path) {
                                    let entries = pane.directory.visible(this.local_ui.hidden);
                                    pane.directory.select(&menu_path, &entries, false, false);
                                }
                                this.local_ui.active = side;
                                this.local_ui.menu = Some((side, event.position));
                                this.local_ui.menu_focus.focus(window, cx);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        })
                        .on_drag(payload, |payload, _, _, cx| cx.new(|_| payload.clone()))
                        .external_drag_payload(|payload: &LocalDrag, _, _| {
                            Some(gpui::ExternalDragPayload::Files(gpui::FileDragPaths::new(
                                payload.native.iter().cloned(),
                            )))
                        });
                    if entry.directory {
                        let destination = entry.path.clone();
                        let external_destination = destination.clone();
                        let highlight = destination.clone();
                        let external_highlight = destination.clone();
                        let drop_entity = weak.clone();
                        let external_entity = weak.clone();
                        let accent = theme.primary();
                        row = row
                            .drag_over::<LocalDrag>(move |style, payload, _, _| {
                                if drop_enabled && valid_folder_drop(&payload.paths, &highlight) {
                                    style
                                        .bg(accent.opacity(0.35))
                                        .border_color(accent)
                                        .border_1()
                                } else {
                                    style
                                }
                            })
                            .drag_over::<gpui::ExternalPaths>(move |style, payload, _, _| {
                                if drop_enabled
                                    && valid_folder_drop(payload.paths(), &external_highlight)
                                {
                                    style
                                        .bg(accent.opacity(0.35))
                                        .border_color(accent)
                                        .border_1()
                                } else {
                                    style
                                }
                            })
                            .on_drop(move |payload: &LocalDrag, _, cx| {
                                let _ = drop_entity.update(cx, |this, cx| {
                                    this.drop_local_files(
                                        side,
                                        payload.paths.as_ref().clone(),
                                        destination.clone(),
                                        cx,
                                    )
                                });
                                cx.stop_propagation();
                            })
                            .on_drop(move |payload: &gpui::ExternalPaths, _, cx| {
                                let _ = external_entity.update(cx, |this, cx| {
                                    this.drop_local_files(
                                        side,
                                        payload.paths().to_vec(),
                                        external_destination.clone(),
                                        cx,
                                    )
                                });
                                cx.stop_propagation();
                            });
                    }
                    row
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&pane.scroll)
        .flex_1()
        .min_h_0();
        let mut table = div()
            .id(format!("files-table-{side}"))
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_w(px(460.0))
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(headers)
                    .child(rows),
            );
        if count == 0 {
            table = table.child(div().p_3().text_color(cx.theme().muted_foreground()).child(
                if pane.loading {
                    "Loading folder…"
                } else if !pane.directory.filter.is_empty() {
                    "No matching files"
                } else {
                    "This folder is empty"
                },
            ));
        }
        let mut panel = div()
            .id(format!("files-pane-{side}"))
            .key_context("MuxtFilePane")
            .debug_selector(move || format!("files-pane-{side}"))
            .track_focus(&pane.focus)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(if self.local_ui.active == side {
                cx.theme().primary()
            } else {
                cx.theme().border()
            })
            .rounded_sm()
            .overflow_hidden()
            .on_key_down(
                cx.listener(move |this, event, window, cx| this.local_key(side, event, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.local_ui.active = side;
                    cx.notify();
                }),
            )
            .child(toolbar)
            .child(address)
            .child(breadcrumbs)
            .child(
                div()
                    .px_1()
                    .pb_1()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(pane.filter.clone()))
                    .child(button(
                        &format!("files-search-{side}"),
                        "Search tree",
                        "search_tree",
                        &target,
                        pane.loading,
                    ))
                    .children(pane.loading.then(|| {
                        button(
                            &format!("files-search-cancel-{side}"),
                            "Cancel",
                            "cancel_search",
                            &target,
                            false,
                        )
                    })),
            )
            .child(table)
            .child(
                div()
                    .h(px(24.0))
                    .flex_shrink_0()
                    .px_2()
                    .text_size(px(11.0))
                    .text_color(cx.theme().muted_foreground())
                    .truncate()
                    .child(format!(
                        "{count} items  ·  {} selected · {}{}",
                        selected.len(),
                        format_bytes(sizes),
                        if pane.loading { "  ·  Loading…" } else { "" }
                    )),
            );
        if let Some(error) = &pane.error {
            panel = panel.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(12.0))
                    .text_color(cx.theme().danger())
                    .child(error.clone()),
            );
        }
        panel = panel
            .on_drop(cx.listener(move |this, payload: &LocalDrag, _, cx| {
                let destination = this.local_ui.panes[side].directory.path.clone();
                this.drop_local_files(side, payload.paths.as_ref().clone(), destination, cx);
                cx.stop_propagation();
            }))
            .on_drop(
                cx.listener(move |this, payload: &gpui::ExternalPaths, _, cx| {
                    let destination = this.local_ui.panes[side].directory.path.clone();
                    this.drop_local_files(side, payload.paths().to_vec(), destination, cx);
                    cx.stop_propagation();
                }),
            );
        panel.into_any_element()
    }
    fn render_local_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((side, anchor)) = self.local_ui.menu else {
            return div().into_any_element();
        };
        let selected = self.local_ui.panes[side].directory.selected.len();
        let busy = self.local_ui.busy();
        let close_menu = cx.listener(move |this, _: &(), window, cx| {
            this.local_ui.menu = None;
            this.local_ui.panes[side].focus.focus(window, cx);
            cx.notify();
        });
        let menu = GuicMenu::new("local-files-context")
            .focusable(self.local_ui.menu_focus.clone())
            .items(vec![
                GuicMenuItem::new("undo", "Undo last file operation")
                    .disabled(busy || self.local_ui.undo.is_empty()),
                GuicMenuItem::new("open", "Open").disabled(selected != 1),
                GuicMenuItem::new("open_system", "Open with default application")
                    .disabled(selected == 0),
                GuicMenuItem::new("preview", "Preview / Properties").disabled(selected != 1),
                GuicMenuItem::new("terminal", "Open terminal here"),
                GuicMenuItem::separator(),
                GuicMenuItem::new("copy", "Copy").disabled(selected == 0),
                GuicMenuItem::new("cut", "Cut").disabled(selected == 0),
                GuicMenuItem::new("paste", "Paste").disabled(busy),
                GuicMenuItem::new("copy_path", "Copy full path"),
                GuicMenuItem::new("insert_paths", "Insert quoted paths into terminal"),
                GuicMenuItem::separator(),
                GuicMenuItem::new("new_file", "New file…").disabled(busy),
                GuicMenuItem::new("mkdir", "New folder…").disabled(busy),
                GuicMenuItem::new("rename", "Rename…").disabled(busy || selected == 0),
                GuicMenuItem::new("trash", "Move to Trash…")
                    .danger(true)
                    .disabled(busy || selected == 0),
            ])
            .on_activate(cx.listener(move |this, action: &SharedString, window, cx| {
                this.apply_local_action(&format!("local.{action}"), &side.to_string(), window, cx);
            }))
            .on_close(move |window, cx| close_menu(&(), window, cx));
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("files-menu-dismiss")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.local_ui.menu = None;
                            this.local_ui.panes[this.local_ui.active]
                                .focus
                                .focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(anchored_context_menu(anchor, menu))
            .into_any_element()
    }
    pub(super) fn render_local_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let side = self.local_ui.active;
        let target = side.to_string();
        let busy = self.local_ui.busy();
        let selected = self.local_ui.panes[side].directory.selected.len();
        let loading = self.local_ui.panes[side].loading;
        let mut places = div()
            .w(px(140.0))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .pr_2()
            .text_size(px(12.0))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(theme.muted_foreground())
                    .child("PLACES"),
            )
            .child(button("files-home", "Home", "home", &target, false))
            .child(button(
                "files-terminal-folder",
                "Terminal folder",
                "terminal_folder",
                &target,
                false,
            ));
        #[cfg(unix)]
        {
            places = places.child(button("files-root", "Filesystem /", "root", &target, false));
        }
        #[cfg(windows)]
        {
            let drives = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
            for letter in b'A'..=b'Z' {
                if drives & (1 << (letter - b'A')) == 0 {
                    continue;
                }
                let root = format!("{}:\\", letter as char);
                places = places.child(button(
                    &format!("files-drive-{letter}"),
                    root.clone(),
                    "root",
                    &format!("{side}:{root}"),
                    false,
                ));
            }
        }
        places = places.child(
            div()
                .px_2()
                .pt_3()
                .text_color(theme.muted_foreground())
                .child("SAVED PLACES"),
        );
        for (index, path) in self.local_ui.bookmarks.iter().enumerate() {
            places = places.child(
                button(
                    &format!("files-place-{index}"),
                    dunce::simplified(path)
                        .file_name()
                        .unwrap_or(dunce::simplified(path).as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    "place",
                    &format!("{side}:{index}"),
                    false,
                )
                .tooltip(dunce::simplified(path).to_string_lossy().into_owned()),
            );
        }
        let mut panes = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .gap_2()
            .child(self.render_local_pane(0, cx));
        if self.local_ui.dual {
            panes = panes.child(self.render_local_pane(1, cx));
        }
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap_2()
            .child(
                div()
                    .id("files-places-scroll")
                    .h_full()
                    .overflow_y_scroll()
                    .child(places),
            )
            .child(panes);
        if let Some(preview) = &self.local_ui.preview {
            body = body.child(
                div()
                    .w(px(300.0))
                    .max_w(relative(0.4))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_l_1()
                    .border_color(theme.border())
                    .px_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child("PREVIEW")
                            .child(button("files-preview-close", "×", "close", &target, false)),
                    )
                    .child(
                        div()
                            .id("files-preview-text")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .text_size(px(12.0))
                            .children(self.local_ui.preview_image.as_ref().map(|image| {
                                gpui::img(image.clone())
                                    .w_full()
                                    .max_h(px(300.0))
                                    .object_fit(gpui::ObjectFit::Contain)
                            }))
                            .child(preview.clone()),
                    ),
            );
        }
        let mut operations = div()
            .max_h(px(100.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(12.0));
        if let Some(job) = &self.local_ui.job
            && job.running
        {
            let bytes = job.progress.bytes.load(Ordering::Relaxed);
            let seconds = job.started.elapsed().as_secs().max(1);
            operations = operations.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(format!(
                        "{} · {} items · {} · {}/s",
                        job.operation.label(),
                        job.progress.items.load(Ordering::Relaxed),
                        format_bytes(bytes),
                        format_bytes(bytes / seconds)
                    ))
                    .child(button(
                        "files-cancel",
                        if job.progress.cancel.load(Ordering::Acquire) {
                            "Cancelling…"
                        } else {
                            "Cancel"
                        },
                        "cancel",
                        "",
                        false,
                    )),
            );
        }
        if let Some((paths, moving)) = &self.local_ui.clipboard {
            operations =
                operations.child(div().text_color(theme.muted_foreground()).child(format!(
                    "{} {} items — choose a destination and Paste",
                    if *moving { "Cut" } else { "Copied" },
                    paths.len()
                )));
        }
        operations = operations.child(
            div()
                .id("files-operation-log")
                .overflow_y_scroll()
                .children(
                    self.local_ui
                        .log
                        .iter()
                        .take(3)
                        .map(|message| div().child(message.clone())),
                ),
        );
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(
                button(
                    "files-undo",
                    self.local_ui
                        .undo
                        .back()
                        .map_or_else(|| "Undo".into(), |batch| format!("Undo {}", batch.label)),
                    "undo",
                    &target,
                    busy || self.local_ui.undo.is_empty(),
                )
                .tooltip("Undo last file operation · Ctrl/Command+Z"),
            )
            .child(button(
                "files-new-folder",
                "New folder",
                "mkdir",
                &target,
                busy || loading,
            ))
            .child(button(
                "files-new-file",
                "New file",
                "new_file",
                &target,
                busy || loading,
            ))
            .child(button("files-copy", "Copy", "copy", &target, selected == 0))
            .child(button("files-cut", "Cut", "cut", &target, selected == 0))
            .child(button(
                "files-paste",
                "Paste",
                "paste",
                &target,
                busy || loading,
            ))
            .child(button(
                "files-rename",
                if selected > 1 {
                    "Batch rename"
                } else {
                    "Rename"
                },
                "rename",
                &target,
                busy || loading || selected == 0,
            ))
            .child(button(
                "files-trash",
                "Trash",
                "trash",
                &target,
                busy || loading || selected == 0,
            ))
            .child(button(
                "files-preview",
                "Preview",
                "preview",
                &target,
                selected != 1,
            ))
            .child(button(
                "files-conflict",
                format!("Conflict: {}", self.local_ui.conflict.label()),
                "conflict",
                "",
                busy,
            ))
            .children(self.local_ui.dual.then(|| {
                button(
                    "files-copy-other",
                    "Copy to other pane",
                    "copy_other",
                    &target,
                    busy || loading || selected == 0,
                )
            }))
            .children(self.local_ui.dual.then(|| {
                button(
                    "files-move-other",
                    "Move to other pane",
                    "move_other",
                    &target,
                    busy || loading || selected == 0,
                )
            }));
        let card = div().id("local-file-explorer").debug_selector(|| "local-file-explorer".into())
            .accessibility(AccessibilityProps::new(Role::Dialog).label("Local file explorer"))
            .size_full().min_h_0().min_w_0().flex().flex_col().gap_2().p_2().bg(theme.background()).border_1().border_color(theme.border()).rounded_lg()
            .child(div().flex().items_center().gap_2().h(px(30.0)).flex_shrink_0()
                .child(div().flex_1().child("FILES  /  Local workspace"))
                .child(button("files-hidden", if self.local_ui.hidden { "Hide hidden" } else { "Show hidden" }, "hidden", "", false))
                .child(button("files-dual", if self.local_ui.dual { "Single pane" } else { "Dual pane" }, "dual", "", false))
                .child(button("files-close", "Back to terminal", "return_terminal", "", false)))
            .child(toolbar).child(body).child(operations)
            .child(div().h(px(18.0)).flex_shrink_0().truncate().text_size(px(11.0)).text_color(theme.muted_foreground()).child("Enter: open · Space: preview · F2: rename · F5: refresh · Ctrl/⌘+L: path · Ctrl/⌘+C/X/V: copy/cut/paste · Esc: return"));
        let portal = guic::core::overlay_portal(
            guic::core::FocusTrap::new(
                "local-files-trap",
                div()
                    .absolute()
                    .inset_0()
                    .p_2()
                    .flex()
                    .bg(theme.foreground().opacity(0.22))
                    .child(card)
                    .child(self.render_local_menu(cx)),
            ),
            guic::core::OverlayPriority::MODAL,
        );
        let explorer = guic::core::OverlayFocus::new("local-files-focus", portal)
            .autofocus(Some(self.local_ui.panes[side].focus.clone()));
        let mut layers = div().absolute().inset_0().child(explorer);
        if let Some(prompt) = &self.local_ui.prompt {
            let (title, description, destructive) = match prompt {
                Prompt::Create(true) => (
                    "New folder",
                    "Enter a folder name. Existing items will never be replaced.".into(),
                    false,
                ),
                Prompt::Create(false) => (
                    "New file",
                    "Enter a filename. Existing items will never be replaced.".into(),
                    false,
                ),
                Prompt::BatchRename(_) => ("Batch rename", "Preview names before applying. Tokens: {name}, {stem}, {ext}, {n}, {n:03}. Existing destinations are never replaced.".into(), false),
                Prompt::Rename(path) => (
                    "Rename",
                    format!(
                        "Rename {}. Existing items will never be replaced.",
                        path.display()
                    ),
                    false,
                ),
                Prompt::Trash(paths) => (
                    "Move to Trash?",
                    format!(
                        "Move {} items to the operating system Trash / Recycle Bin?\n{}",
                        paths.len(),
                        paths
                            .iter()
                            .take(8)
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                    true,
                ),
            };
            let dialog = Dialog::new("local-files-prompt")
                .open(true)
                .title(title)
                .description(description)
                .autofocus_target(if destructive {
                    self.local_ui.menu_focus.clone()
                } else {
                    self.local_ui.name.read(cx).focus_handle(cx)
                })
                .content(
                    div()
                        .id("files-prompt-content")
                        .min_h(px(1.0))
                        .tab_index(0)
                        .track_focus(&self.local_ui.menu_focus)
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                this.apply_local_action(
                                    "local.cancel_prompt",
                                    &side.to_string(),
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            } else if event.keystroke.key == "enter" && !destructive {
                                this.apply_local_action(
                                    "local.confirm",
                                    &side.to_string(),
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            }
                        }))
                        .children((!destructive).then(|| self.local_ui.name.clone()))
                        .children(if let Prompt::BatchRename(paths) = prompt {
                            let pattern = self.local_ui.name.read(cx).current_value();
                            let preview = match files::rename_plan(paths, pattern) {
                                Ok(plan) => plan
                                    .iter()
                                    .take(8)
                                    .map(|(from, to)| {
                                        format!(
                                            "{} → {}",
                                            from.file_name().unwrap_or_default().to_string_lossy(),
                                            to.file_name().unwrap_or_default().to_string_lossy()
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                Err(error) => error.to_string(),
                            };
                            Some(
                                div()
                                    .id("files-rename-preview")
                                    .debug_selector(|| "files-rename-preview".into())
                                    .mt_2()
                                    .text_size(px(12.0))
                                    .child(format!("{} selected\n{}", paths.len(), preview)),
                            )
                        } else {
                            None
                        }),
                )
                .primary_label(if destructive { "Move to Trash" } else { "Save" })
                .secondary_label("Cancel")
                .on_confirm(cx.listener(move |this, _, window, cx| {
                    this.apply_local_action("local.confirm", &side.to_string(), window, cx);
                }))
                .on_cancel(cx.listener(move |this, _, window, cx| {
                    this.apply_local_action("local.cancel_prompt", &side.to_string(), window, cx);
                }))
                .dismissible(true);
            layers = layers.child(dialog);
        }
        layers.into_any_element()
    }
}

impl Drop for LocalUi {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.progress.cancel.store(true, Ordering::Release);
        }
        for pane in &self.panes {
            pane.search_cancel.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn explorer_shortcut_opens_from_terminal_focus(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let settings = AppSettings {
            default_profile: "missing-test-shell".into(),
            ..AppSettings::default()
        };
        cx.update(|cx| cx.bind_keys(configured_key_bindings(&settings)));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(settings, None, root.path().join("workspace.json"), cx)
        });
        let terminal = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal");
        cx.simulate_click(terminal.center(), Modifiers::none());
        cx.simulate_keystrokes("secondary-shift-e");
        workspace.update(cx, |this, _| {
            assert_eq!(this.info_dialog, Some(InfoDialog::LocalFiles));
        });
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |this, _| assert!(this.info_dialog.is_none()));
        cx.simulate_keystrokes("secondary-shift-p");
        workspace.update(cx, |this, _| assert!(this.palette_open));
    }

    #[gpui::test]
    fn local_explorer_virtualizes_selects_and_preserves_terminal_layout(cx: &mut TestAppContext) {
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
            for side in 0..2 {
                let entries = (0..10_000)
                    .map(|index| files::Entry {
                        path: root.path().join(format!("file-{index:05}.txt")),
                        name: format!("file-{index:05}.txt"),
                        directory: false,
                        link: false,
                        hidden: false,
                        size: index,
                        modified: None,
                        readonly: false,
                    })
                    .collect();
                this.local_ui.panes[side]
                    .directory
                    .commit(root.path().into(), entries, None);
            }
            this.local_ui.dual = true;
            this.info_dialog = Some(InfoDialog::LocalFiles);
            cx.notify();
        });
        for (width, height) in [(1440., 900.), (1024., 768.), (800., 600.)] {
            cx.simulate_resize(size(px(width), px(height)));
            let card = cx.debug_bounds("local-file-explorer").expect("explorer");
            let left = cx.debug_bounds("files-pane-0").expect("left");
            let right = cx.debug_bounds("files-pane-1").expect("right");
            assert!(
                card.right() <= px(width) && card.bottom() <= px(height),
                "{width}x{height}: {card:?}"
            );
            assert!(left.right() < right.left() && right.right() <= card.right());
            assert!(left.size.height > px(150.));
        }
        let first = cx.debug_bounds("files-row-0-0").expect("first row");
        assert_eq!(first.size.height, px(26.));
        assert!(cx.debug_bounds("files-row-0-9999").is_none());
        cx.simulate_click(first.center(), Modifiers::none());
        cx.simulate_keystrokes("shift-down");
        workspace.update(cx, |this, _| {
            assert_eq!(this.local_ui.panes[0].directory.selected.len(), 2)
        });
        cx.simulate_keystrokes("end");
        assert!(cx.debug_bounds("files-row-0-9999").is_some());
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |this, cx| {
            assert!(this.info_dialog.is_none());
            assert_eq!(this.panes.len(), 1);
            assert_eq!(this.local_ui.panes[0].directory.selected.len(), 1);
            this.terminate_all_sessions();
            cx.notify();
        });
    }

    #[gpui::test]
    fn clicking_file_prompt_input_does_not_dismiss_dialog(cx: &mut TestAppContext) {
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
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                let (path, entries) = files::list(root.path()).expect("list");
                this.local_ui.panes[0].directory.commit(path, entries, None);
                this.info_dialog = Some(InfoDialog::LocalFiles);
                this.apply_local_action("local.new_file", "0", window, cx);
            });
        });
        assert!(cx.debug_bounds("local-file-explorer").is_some());
        let input = cx
            .debug_bounds("guic-text-input-local-file-name")
            .expect("prompt content");
        cx.simulate_click(input.center(), gpui::Modifiers::none());
        cx.simulate_resize(size(px(480.0), px(280.0)));
        let card = cx.debug_bounds("guic-dialog-card").expect("bounded dialog");
        assert!(card.left() >= px(0.0) && card.right() <= px(480.0));
        assert!(card.top() >= px(0.0) && card.bottom() <= px(280.0));
        workspace.update(cx, |this, _| {
            assert!(
                this.local_ui.prompt.is_some(),
                "clicking the input must not cancel the prompt"
            );
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn local_trash_confirmation_cancel_never_mutates_files(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let file = root.path().join("keep.txt");
        fs::write(&file, "keep").expect("file");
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
            let (path, entries) = files::list(root.path()).expect("list");
            let chosen = entries
                .iter()
                .find(|e| e.name == "keep.txt")
                .expect("file")
                .path
                .clone();
            this.local_ui.panes[0].directory.commit(path, entries, None);
            this.local_ui.panes[0].directory.selected.insert(chosen);
            this.info_dialog = Some(InfoDialog::LocalFiles);
            cx.notify();
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.apply_local_action("local.trash", "0", window, cx);
            });
        });
        workspace.update(cx, |this, _| {
            assert!(matches!(this.local_ui.prompt, Some(Prompt::Trash(_))));
            assert!(!this.local_ui.busy());
        });
        assert!(cx.debug_bounds("guic-dialog-card").is_some());
        cx.simulate_keystrokes("escape");
        assert_eq!(fs::read_to_string(file).expect("preserved"), "keep");
        workspace.update(cx, |this, cx| {
            assert!(this.local_ui.prompt.is_none());
            this.terminate_all_sessions();
            cx.notify();
        });
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use gpui::TestAppContext;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn explorer_uses_live_shell_directory_without_osc7_and_preserves_browsing(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path().canonicalize().expect("root");
        let home = root.join("test home \u{1f3e0}");
        fs::create_dir(&home).expect("home");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    startup_directory: Some(root.clone()),
                    ..AppSettings::default()
                },
                None,
                root.join("workspace.json"),
                cx,
            )
        });
        let (ready, output) = std::sync::mpsc::channel();
        let shell = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/sh"
        };
        let mut session = LocalPtySession::spawn_task_with_notifier(
            shell,
            ["-fc", "cd ~ && printf x && read value"],
            Some(root.clone()),
            [("HOME", home.to_str().expect("UTF-8 path"))],
            80,
            24,
            move || {
                let _ = ready.send(());
            },
        )
        .expect("shell");
        output
            .recv_timeout(Duration::from_secs(5))
            .expect("shell changed directory");
        assert_eq!(session.drain_output(), b"x");
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                assert_eq!(this.local_terminal_directory(), Some(root.clone()));
                this.panes[0].session = Some(session);
                this.open_local_files(window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                for pane in &this.local_ui.panes {
                    assert_eq!(pane.directory.path, home);
                }
                this.apply_local_action("local.up", "0", window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.dismiss_local_files(window, cx);
                this.open_local_files(window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                assert_eq!(this.local_ui.panes[0].directory.path, root);
                assert_eq!(this.local_ui.panes[1].directory.path, home);
                this.apply_local_action("local.terminal_folder", "0", window, cx);
            });
        });
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert_eq!(this.local_ui.panes[0].directory.path, home);
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn local_copy_paste_and_terminal_directory_use_the_visible_pane(cx: &mut TestAppContext) {
        cx.update(guic::init);
        cx.update(|cx| apply_workspace_key_bindings(&AppSettings::default(), cx));
        let root = tempfile::tempdir().expect("fixture");
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source).expect("source");
        fs::create_dir(&destination).expect("destination");
        fs::write(source.join("file.txt"), "copied").expect("file");
        let source = source.canonicalize().expect("source path");
        let destination = destination.canonicalize().expect("destination path");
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
            for (side, path) in [&source, &destination].into_iter().enumerate() {
                let (path, entries) = files::list(path).expect("list");
                this.local_ui.panes[side]
                    .directory
                    .commit(path, entries, None);
            }
            this.local_ui.panes[0]
                .directory
                .selected
                .insert(source.join("file.txt"));
            this.info_dialog = Some(InfoDialog::LocalFiles);
            this.local_ui.dual = true;
            cx.notify();
        });
        cx.update(|window, cx| {
            workspace.read(cx).local_ui.panes[0]
                .focus
                .clone()
                .focus(window, cx);
        });
        cx.simulate_keystrokes("secondary-c");
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.apply_local_action("local.paste", "1", window, cx);
                assert!(this.local_ui.busy());
                assert!(!this.persist_before_close(cx));
            });
        });
        cx.run_until_parked();
        assert_eq!(
            fs::read(destination.join("file.txt")).expect("pasted"),
            b"copied"
        );
        assert!(source.join("file.txt").exists());
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                assert!(!this.local_ui.busy());
                this.apply_local_action("local.terminal", "1", window, cx);
                assert_eq!(
                    this.active_pane()
                        .expect("terminal")
                        .working_directory
                        .as_ref(),
                    Some(&destination)
                );
                assert!(this.info_dialog.is_none());
                this.terminate_all_sessions();
            });
        });
    }

    #[gpui::test]
    fn editing_recursive_filter_returns_to_the_complete_folder(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        fs::write(root.path().join("alpha.txt"), "a").expect("alpha");
        fs::write(root.path().join("beta.txt"), "b").expect("beta");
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
            let (path, entries) = files::list(root.path()).expect("list");
            this.local_ui.panes[0].directory.commit(path, entries, None);
            this.local_ui.panes[0].directory.filter = "alpha".into();
            this.info_dialog = Some(InfoDialog::LocalFiles);
            this.search_local_tree(0, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert!(this.local_ui.panes[0].searching);
            assert_eq!(this.local_ui.panes[0].directory.entries.len(), 1);
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.apply_local_action("local.filter", "0:beta", window, cx);
            })
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            let pane = &this.local_ui.panes[0];
            assert!(!pane.searching);
            assert_eq!(pane.directory.visible(false)[0].name, "beta.txt");
            // Editing while a recursive worker is pending must invalidate it too.
            this.search_local_tree(0, cx);
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.apply_local_action("local.filter", "0:alpha", window, cx);
            })
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert!(!this.local_ui.panes[0].searching);
            assert_eq!(
                this.local_ui.panes[0].directory.visible(false)[0].name,
                "alpha.txt"
            );
            this.local_ui.panes[0].path = path_field(0, ".", cx);
            let path = this.local_ui.panes[0].directory.path.clone();
            this.load_local_directory(0, path, None, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            let pane = &this.local_ui.panes[0];
            assert_eq!(
                pane.path.read(cx).current_value(),
                dunce::simplified(&pane.directory.path).to_string_lossy()
            );
            #[cfg(windows)]
            {
                assert!(pane.directory.path.to_string_lossy().starts_with(r"\\?\"));
                assert!(!pane.path.read(cx).current_value().starts_with(r"\\?\"));
            }
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn local_navigation_ignores_stale_results_and_retains_failed_location(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        let a = root.path().join("a");
        let b = root.path().join("b");
        fs::create_dir(&a).expect("a");
        fs::create_dir(&b).expect("b");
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
            this.load_local_directory(0, a, None, cx);
            this.load_local_directory(0, b.clone(), None, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(
                this.local_ui.panes[0].directory.path,
                b.canonicalize().expect("b")
            );
            this.load_local_directory(0, root.path().join("missing"), None, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            assert_eq!(
                this.local_ui.panes[0].directory.path,
                b.canonicalize().expect("b")
            );
            assert!(this.local_ui.panes[0].error.is_some());
            this.terminate_all_sessions();
            cx.notify();
        });
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    #[test]
    fn folder_drop_highlight_excludes_self_descendants_and_original_folder() {
        let root = std::env::temp_dir();
        let file = root.join("test.md");
        assert!(valid_folder_drop(
            std::slice::from_ref(&file),
            &root.join("test")
        ));
        assert!(!valid_folder_drop(&[file], &root));
        let folder = root.join("folder");
        assert!(!valid_folder_drop(std::slice::from_ref(&folder), &folder));
        assert!(!valid_folder_drop(
            std::slice::from_ref(&folder),
            &folder.join("child")
        ));
    }

    #[gpui::test]
    fn dragging_a_file_onto_a_folder_row_moves_into_that_folder(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path().canonicalize().expect("root");
        fs::create_dir(root.join("test")).expect("folder");
        fs::write(root.join("test.md"), "move me").expect("source");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..AppSettings::default()
                },
                None,
                root.join("workspace.json"),
                cx,
            )
        });
        let (folder_index, file_index) = workspace.update(cx, |this, cx| {
            let (path, entries) = files::list(&root).expect("listing");
            this.local_ui.panes[0].directory.commit(path, entries, None);
            this.info_dialog = Some(InfoDialog::LocalFiles);
            let visible = this.local_ui.panes[0].directory.visible(false);
            let folder = visible
                .iter()
                .position(|e| e.name == "test")
                .expect("folder");
            let file = visible
                .iter()
                .position(|e| e.name == "test.md")
                .expect("file");
            cx.notify();
            (folder, file)
        });
        assert_eq!((folder_index, file_index), (0, 1));
        let source = cx
            .debug_bounds("files-row-0-1")
            .expect("source row")
            .center();
        let target = cx
            .debug_bounds("files-row-0-0")
            .expect("target row")
            .center();
        cx.simulate_mouse_move(source, None, Modifiers::none());
        cx.simulate_mouse_down(source, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            source + gpui::point(px(15.0), px(0.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            !root.join("test.md").exists(),
            "same-filesystem drag must move the source"
        );
        assert_eq!(
            fs::read(root.join("test/test.md")).expect("nested destination"),
            b"move me"
        );
        workspace.update(cx, |this, cx| {
            assert!(
                this.local_ui
                    .log
                    .front()
                    .expect("result")
                    .contains("1 moved")
            );
            this.terminate_all_sessions();
            cx.notify();
        });
    }
}

#[cfg(test)]
mod refinement_tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn batch_rename_preview_execute_and_keyboard_undo(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("fixture operation succeeds");
        let root = fixture
            .path()
            .canonicalize()
            .expect("fixture operation succeeds");
        fs::write(root.join("alpha.txt"), "alpha").expect("fixture operation succeeds");
        fs::write(root.join("beta.txt"), "beta").expect("fixture operation succeeds");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..AppSettings::default()
                },
                None,
                root.join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, cx| {
            let (path, entries) = files::list(&root).expect("fixture operation succeeds");
            this.local_ui.panes[0].directory.commit(path, entries, None);
            this.local_ui.panes[0].directory.selected =
                [root.join("alpha.txt"), root.join("beta.txt")]
                    .into_iter()
                    .collect();
            this.info_dialog = Some(InfoDialog::LocalFiles);
            cx.notify();
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.apply_local_action("local.rename", "0", window, cx);
            })
        });
        assert!(cx.debug_bounds("files-rename-preview").is_some());
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.simulate_input("{n:03}-{name}");
        workspace.update(cx, |this, cx| {
            assert_eq!(this.local_ui.name.read(cx).current_value(), "{n:03}-{name}");
        });
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{modifier}-a {modifier}-c"));
        workspace.update(cx, |_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("{n:03}-{name}")
            );
        });
        cx.simulate_keystrokes(&format!("{modifier}-x"));
        workspace.update(cx, |this, cx| {
            assert_eq!(this.local_ui.name.read(cx).current_value(), "");
        });
        cx.simulate_keystrokes(&format!("{modifier}-v"));
        workspace.update(cx, |this, cx| {
            assert_eq!(this.local_ui.name.read(cx).current_value(), "{n:03}-{name}");
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            fs::read(root.join("001-alpha.txt")).expect("fixture operation succeeds"),
            b"alpha"
        );
        assert_eq!(
            fs::read(root.join("002-beta.txt")).expect("fixture operation succeeds"),
            b"beta"
        );
        workspace.update(cx, |this, _| {
            assert_eq!(this.local_ui.undo.len(), 1);
            assert!(this.local_ui.prompt.is_none());
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        });
        cx.run_until_parked();
        assert_eq!(
            fs::read(root.join("alpha.txt")).expect("fixture operation succeeds"),
            b"alpha"
        );
        assert_eq!(
            fs::read(root.join("beta.txt")).expect("fixture operation succeeds"),
            b"beta"
        );
        let image = root.join("preview.png");
        image::RgbaImage::new(64, 32)
            .save(&image)
            .expect("preview fixture");
        workspace.update(cx, |this, cx| {
            assert!(this.local_ui.undo.is_empty());
            this.local_preview(image, cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert!(this.local_ui.preview_image.is_some());
            assert!(
                this.local_ui
                    .preview
                    .as_ref()
                    .is_some_and(|text| text.contains("64 × 32 pixels"))
            );
        });
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |this, _| {
            assert!(this.local_ui.preview_image.is_none());
            assert!(this.local_ui.preview.is_none());
            assert!(this.info_dialog.is_some());
            this.terminate_all_sessions();
        });
    }
}
