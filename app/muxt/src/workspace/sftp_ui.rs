//! Dense, keyboard-accessible dual-pane SFTP explorer.
use super::menus::anchored_context_menu;
use super::sftp_explorer::{Explorer, Side, modified_label};
use super::sftp_transfers::{format_bytes, transfer_decision_label};
use super::*;
use crate::sftp::{SftpSort, TransferState};
use gpui::{ScrollStrategy, UniformListScrollHandle, uniform_list};

#[derive(Clone)]
struct FileDrag {
    side: Side,
    directory: String,
    names: Vec<String>,
    generation: u64,
}
impl Render for FileDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = guic::tokens::Theme::global(cx);
        div()
            .px_3()
            .py_2()
            .rounded_sm()
            .bg(theme.primary())
            .text_color(theme.background())
            .child(format!(
                "{} {} file(s)",
                if self.side == Side::Local {
                    "Upload"
                } else {
                    "Download"
                },
                self.names.len()
            ))
    }
}

pub struct PaneUi {
    pub view: Explorer,
    path: Entity<TextInput>,
    filter: Entity<TextInput>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}
pub struct SftpUi {
    pub local: PaneUi,
    pub remote: PaneUi,
    active: Side,
    queue_tab: usize,
    menu: Option<(Side, Point<Pixels>)>,
    menu_focus: FocusHandle,
    split: f32,
    split_dragging: bool,
}
impl SftpUi {
    pub fn new(cx: &mut Context<TerminalWorkspace>) -> Self {
        Self {
            local: PaneUi::new(Side::Local, cx),
            remote: PaneUi::new(Side::Remote, cx),
            active: Side::Local,
            queue_tab: 0,
            menu: None,
            menu_focus: cx.focus_handle(),
            split: 0.5,
            split_dragging: false,
        }
    }
    fn pane(&self, side: Side) -> &PaneUi {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }
    fn pane_mut(&mut self, side: Side) -> &mut PaneUi {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }
}
impl PaneUi {
    fn new(side: Side, cx: &mut Context<TerminalWorkspace>) -> Self {
        Self {
            view: Explorer::default(),
            path: path_input(side, "", cx),
            filter: cx.new(|cx| {
                TextInput::search(format!("sftp-{}-filter", side.key()), cx)
                    .placeholder("Filter files…")
                    .accessible_label(format!("Filter {} files", side.key()))
                    .size(ComponentSize::Small)
                    .full_width(true)
                    .on_change(move |value, window, cx| {
                        dispatch(
                            "explorer.filter",
                            &format!("{}:{value}", side.key()),
                            window,
                            cx,
                        )
                    })
            }),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        }
    }
}
fn path_input(side: Side, value: &str, cx: &mut Context<TerminalWorkspace>) -> Entity<TextInput> {
    cx.new(|cx| {
        TextInput::new(format!("sftp-{}-path", side.key()), cx)
            .value(value)
            .placeholder("Absolute directory path")
            .accessible_label(format!("{} directory path", side.key()))
            .size(ComponentSize::Small)
            .full_width(true)
    })
}
fn dispatch(operation: &str, target: &str, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(ApplySetting {
            operation: operation.into(),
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
        "explorer.back" => "Back to previous folder".into(),
        "explorer.forward" => "Forward to next folder".into(),
        "explorer.up" => "Parent folder".into(),
        "explorer.home" => "Home directory".into(),
        "explorer.refresh" => "Refresh folder".into(),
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
fn cell(text: impl Into<SharedString>, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .px_2()
        .truncate()
        .child(text.into())
}

impl TerminalWorkspace {
    pub(super) fn focus_sftp_explorer(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sftp_ui.active = side;
        self.sftp_ui.pane(side).focus.focus(window, cx);
    }

    fn explorer_entries(&self, side: Side) -> Vec<sftp::SftpEntry> {
        let Some(browser) = &self.sftp_browser else {
            return Vec::new();
        };
        self.sftp_ui.pane(side).view.visible(
            match side {
                Side::Local => &browser.local_entries,
                Side::Remote => &browser.entries,
            },
            browser.show_hidden,
        )
    }
    fn explorer_busy(&self, side: Side) -> bool {
        self.sftp_browser.as_ref().is_none_or(|browser| match side {
            Side::Local => browser.local_busy,
            Side::Remote => browser.busy,
        })
    }
    fn explorer_ready(&self, side: Side) -> bool {
        !self.explorer_busy(side)
            && (side == Side::Local
                || self
                    .sftp_browser
                    .as_ref()
                    .is_some_and(|browser| browser.home_resolved))
    }

    pub(super) fn restore_sftp_explorer_path(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.sftp_ui.pane_mut(side);
        pane.view.cancel_navigation();
        if !pane.view.directory.is_empty() {
            pane.path = path_input(side, &pane.view.directory, cx);
        }
    }

    pub(super) fn prune_sftp_selection(&mut self, side: Side) {
        let visible = self.explorer_entries(side);
        self.sftp_ui.pane_mut(side).view.retain_visible(&visible);
    }

    pub(super) fn sync_sftp_explorer(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(browser) = &self.sftp_browser else {
            return;
        };
        let path = match side {
            Side::Local => browser.local_path.display().to_string(),
            Side::Remote => browser.remote_path.as_str().to_owned(),
        };
        let pane = self.sftp_ui.pane_mut(side);
        let changed = pane.view.directory != path;
        pane.view.commit_directory(path.clone());
        if changed {
            pane.scroll.scroll_to_item(0, ScrollStrategy::Top);
            pane.path = path_input(side, &path, cx);
        }
        let visible = self.explorer_entries(side);
        self.sftp_ui.pane_mut(side).view.retain_visible(&visible);
    }
    pub(super) fn close_sftp_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sftp_request_cancel.store(true, Ordering::Release);
        self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
        for cancellation in self.sftp_cancellations.values() {
            cancellation.store(true, Ordering::Release);
        }
        self.sftp_cancellations.clear();
        self.sftp_download_destinations.clear();
        self.sftp_browser_generation = self.sftp_browser_generation.wrapping_add(1);
        self.sftp_browser = None;
        self.sftp_prompt = None;
        self.info_dialog = None;
        self.sftp_ui.menu = None;
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }
    fn explorer_go(&mut self, side: Side, path: String, cx: &mut Context<Self>) {
        if !self.explorer_ready(side) {
            return;
        }
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        match side {
            Side::Local => {
                let path = PathBuf::from(path);
                if !path.is_absolute() {
                    browser.local_error = Some("Enter an absolute directory path.".into());
                    cx.notify();
                    return;
                }
                browser.local_path = path;
                self.refresh_sftp_local(cx);
            }
            Side::Remote => match RemotePath::parse(&path) {
                Ok(path) => {
                    browser.remote_path = path;
                    self.refresh_sftp_browser(cx);
                }
                Err(error) => {
                    browser.error = Some(error.to_string());
                    cx.notify();
                }
            },
        }
    }
    fn explorer_activate(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if !self.explorer_ready(side) {
            return;
        }
        let selected = &self.sftp_ui.pane(side).view.selected;
        let entries: Vec<_> = self
            .explorer_entries(side)
            .into_iter()
            .filter(|e| selected.contains(&e.name))
            .collect();
        if entries.len() == 1 && entries[0].directory && !entries[0].symlink {
            let Some(browser) = &self.sftp_browser else {
                return;
            };
            let path = match side {
                Side::Local => browser
                    .local_path
                    .join(&entries[0].name)
                    .display()
                    .to_string(),
                Side::Remote => match browser.remote_path.join(&entries[0].name) {
                    Ok(path) => path.as_str().to_owned(),
                    Err(_) => return,
                },
            };
            self.explorer_go(side, path, cx);
        } else {
            self.explorer_transfer(side, cx);
        }
        self.sftp_ui.pane(side).focus.focus(window, cx);
    }
    fn explorer_transfer(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.explorer_ready(Side::Local) || !self.explorer_ready(Side::Remote) {
            return;
        }
        let selected = &self.sftp_ui.pane(side).view.selected;
        let entries: Vec<_> = self
            .explorer_entries(side)
            .into_iter()
            .filter(|e| selected.contains(&e.name) && !e.symlink)
            .collect();
        let Some(browser) = &self.sftp_browser else {
            return;
        };
        let local = browser.local_path.clone();
        for entry in entries {
            match side {
                Side::Local => self.queue_sftp_upload(local.join(&entry.name), cx),
                Side::Remote => self.queue_sftp_download(&entry.name, entry.size, cx),
            }
        }
        self.sftp_ui.queue_tab = 0;
    }
    fn explorer_select(
        &mut self,
        side: Side,
        name: &str,
        extend: bool,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.explorer_ready(side) {
            return;
        }
        let entries = self.explorer_entries(side);
        self.sftp_ui
            .pane_mut(side)
            .view
            .select(name, &entries, extend, toggle);
        self.sftp_ui.active = side;
        self.sftp_ui.pane(side).focus.focus(window, cx);
        cx.notify();
    }
    fn explorer_key(
        &mut self,
        side: Side,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sftp_ui.pane(side).focus.is_focused(window) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let entries = self.explorer_entries(side);
        if !self.explorer_ready(side) {
            return;
        }
        match key {
            "up" | "down" | "home" | "end" if !entries.is_empty() => {
                let view = &self.sftp_ui.pane(side).view;
                let current = view
                    .cursor
                    .as_ref()
                    .and_then(|name| entries.iter().position(|e| &e.name == name));
                let index = match key {
                    "home" => 0,
                    "end" => entries.len() - 1,
                    "up" => current.unwrap_or(1).saturating_sub(1),
                    _ => current.map_or(0, |i| (i + 1).min(entries.len() - 1)),
                };
                self.explorer_select(
                    side,
                    &entries[index].name,
                    modifiers.shift,
                    false,
                    window,
                    cx,
                );
                self.sftp_ui
                    .pane(side)
                    .scroll
                    .scroll_to_item(index, ScrollStrategy::Nearest);
            }
            "a" if modifiers.platform || modifiers.control => {
                self.sftp_ui.pane_mut(side).view.selected =
                    entries.iter().map(|e| e.name.clone()).collect();
            }
            "enter" => self.explorer_activate(side, window, cx),
            "backspace" => {
                self.apply_sftp_explorer_action("explorer.up", side.key(), window, cx);
            }
            "f5" => {
                self.apply_sftp_explorer_action("explorer.refresh", side.key(), window, cx);
            }
            "f2" => {
                self.apply_sftp_explorer_action("explorer.rename", side.key(), window, cx);
            }
            "delete" => {
                self.apply_sftp_explorer_action("explorer.delete", side.key(), window, cx);
            }
            "l" if modifiers.platform || modifiers.control => self
                .sftp_ui
                .pane(side)
                .path
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn apply_sftp_explorer_action(
        &mut self,
        action: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !action.starts_with("explorer.") {
            return false;
        }
        if self.sftp_browser.is_none() {
            return true;
        }
        let side = if target == "local" || target.starts_with("local:") {
            Side::Local
        } else {
            Side::Remote
        };
        let value = target.split_once(':').map_or("", |(_, value)| value);
        self.sftp_ui.menu = None;
        match action {
            "explorer.close" => self.close_sftp_browser(window, cx),
            "explorer.filter" => {
                self.sftp_ui.pane_mut(side).view.filter = value.into();
                let visible = self.explorer_entries(side);
                self.sftp_ui.pane_mut(side).view.retain_visible(&visible);
                self.sftp_ui
                    .pane(side)
                    .scroll
                    .scroll_to_item(0, ScrollStrategy::Top);
            }
            "explorer.sort" => {
                self.sftp_ui.pane_mut(side).view.sort_by(match value {
                    "size" => SftpSort::Size,
                    "modified" => SftpSort::Modified,
                    _ => SftpSort::Name,
                });
            }
            "explorer.go" => {
                let path = self
                    .sftp_ui
                    .pane(side)
                    .path
                    .read(cx)
                    .current_value()
                    .to_owned();
                self.explorer_go(side, path, cx);
            }
            "explorer.back" | "explorer.forward" if self.explorer_ready(side) => {
                if let Some(path) = self
                    .sftp_ui
                    .pane_mut(side)
                    .view
                    .history_target(action.ends_with("forward"))
                {
                    self.explorer_go(side, path, cx);
                }
            }
            "explorer.up" if self.explorer_ready(side) => {
                let browser = self.sftp_browser.as_ref().expect("browser checked");
                let path = match side {
                    Side::Local => browser
                        .local_path
                        .parent()
                        .unwrap_or(&browser.local_path)
                        .display()
                        .to_string(),
                    Side::Remote => browser.remote_path.parent().as_str().to_owned(),
                };
                self.explorer_go(side, path, cx);
            }
            "explorer.home" if !self.explorer_busy(side) => match side {
                Side::Local => {
                    if let Some(path) = platform_home_directory() {
                        self.explorer_go(side, path.display().to_string(), cx);
                    }
                }
                Side::Remote => {
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.home_resolved = false;
                    }
                    self.refresh_sftp_browser(cx);
                }
            },
            "explorer.refresh" => match side {
                Side::Local => self.refresh_sftp_local(cx),
                Side::Remote => self.refresh_sftp_browser(cx),
            },
            "explorer.activate" => self.explorer_activate(side, window, cx),
            "explorer.transfer" => self.explorer_transfer(side, cx),
            "explorer.copy_path" => {
                let browser = self.sftp_browser.as_ref().expect("browser checked");
                let paths = self
                    .sftp_ui
                    .pane(side)
                    .view
                    .selected
                    .iter()
                    .filter_map(|name| match side {
                        Side::Local => Some(browser.local_path.join(name).display().to_string()),
                        Side::Remote => browser
                            .remote_path
                            .join(name)
                            .ok()
                            .map(|p| p.as_str().to_owned()),
                    })
                    .collect::<Vec<_>>();
                cx.write_to_clipboard(ClipboardItem::new_string(if paths.is_empty() {
                    self.sftp_ui.pane(side).view.directory.clone()
                } else {
                    paths.join("\n")
                }));
            }
            "explorer.delete" if self.explorer_ready(side) => {
                let selected = &self.sftp_ui.pane(side).view.selected;
                let entries = self
                    .explorer_entries(side)
                    .into_iter()
                    .filter(|entry| selected.contains(&entry.name))
                    .collect::<Vec<_>>();
                if !entries.is_empty() {
                    let browser = self.sftp_browser.as_ref().expect("browser");
                    self.pending_confirmation = Some(match side {
                        Side::Local => PendingConfirmation::DeleteLocal(
                            entries
                                .iter()
                                .map(|entry| {
                                    (
                                        browser.local_path.join(&entry.name),
                                        entry.directory && !entry.symlink,
                                    )
                                })
                                .collect(),
                        ),
                        Side::Remote => PendingConfirmation::DeleteRemote(
                            entries
                                .iter()
                                .filter_map(|entry| {
                                    browser
                                        .remote_path
                                        .join(&entry.name)
                                        .ok()
                                        .map(|path| (path, entry.directory && !entry.symlink))
                                })
                                .collect(),
                        ),
                    });
                }
            }
            "explorer.rename" if self.explorer_ready(side) => {
                let selected = &self.sftp_ui.pane(side).view.selected;
                if selected.len() == 1
                    && let Some(name) = selected.first().cloned()
                {
                    match side {
                        Side::Remote => self.apply_setting("sftp.rename", &name, window, cx),
                        Side::Local => {
                            let path = self
                                .sftp_browser
                                .as_ref()
                                .expect("browser checked")
                                .local_path
                                .join(&name);
                            self.begin_sftp_prompt(SftpPrompt::LocalRename(path), name, window, cx);
                        }
                    }
                }
            }
            "explorer.mkdir" if self.explorer_ready(side) => {
                let prompt = match side {
                    Side::Remote => SftpPrompt::CreateDirectory,
                    Side::Local => SftpPrompt::LocalCreateDirectory(
                        self.sftp_browser
                            .as_ref()
                            .expect("browser checked")
                            .local_path
                            .clone(),
                    ),
                };
                self.begin_sftp_prompt(prompt, String::new(), window, cx);
            }
            "explorer.queue_tab" => self.sftp_ui.queue_tab = target.parse().unwrap_or(0),
            "explorer.clear_completed" => {
                if let Some(browser) = &mut self.sftp_browser {
                    browser.transfers.clear_completed();
                }
            }
            "explorer.cancel_all" => {
                let ids = self
                    .sftp_browser
                    .as_ref()
                    .expect("browser checked")
                    .transfers
                    .transfers()
                    .iter()
                    .filter(|t| matches!(t.state, TransferState::Queued | TransferState::Running))
                    .map(|t| t.id)
                    .collect::<Vec<_>>();
                for id in ids {
                    if let Some(cancelled) = self.sftp_cancellations.get(&id) {
                        cancelled.store(true, Ordering::Release);
                    }
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.transfers.cancel(id);
                    }
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    fn render_explorer_pane(&self, side: Side, cx: &mut Context<Self>) -> AnyElement {
        let browser = self.sftp_browser.as_ref().expect("SFTP browser");
        let pane = self.sftp_ui.pane(side);
        let theme = guic::tokens::Theme::global(cx).clone();
        let entries = Rc::new(self.explorer_entries(side));
        let selected = pane.view.selected.clone();
        let busy = self.explorer_busy(side);
        let ready = self.explorer_ready(side);
        let key = side.key();
        let error = match side {
            Side::Local => &browser.local_error,
            Side::Remote => &browser.error,
        };
        let count = entries.len();
        let selected_count = selected.len();
        let transferable = entries
            .iter()
            .any(|e| selected.contains(&e.name) && !e.symlink);
        let folders = entries.iter().filter(|e| e.directory).count();
        let total_bytes: u64 = entries
            .iter()
            .filter(|e| !e.directory)
            .map(|e| e.size)
            .fold(0, u64::saturating_add);
        let path = pane.path.clone();
        let toolbar = div()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .flex()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .px_2()
            .py_1()
            .child(
                button(
                    &format!("{key}-back"),
                    "‹",
                    "explorer.back",
                    key,
                    !ready || !pane.view.can_back(),
                )
                .tooltip("Back"),
            )
            .child(
                button(
                    &format!("{key}-forward"),
                    "›",
                    "explorer.forward",
                    key,
                    !ready || !pane.view.can_forward(),
                )
                .tooltip("Forward"),
            )
            .child(
                button(&format!("{key}-up"), "↑", "explorer.up", key, !ready)
                    .tooltip("Parent folder · Backspace"),
            )
            .child(
                button(&format!("{key}-home"), "⌂", "explorer.home", key, busy)
                    .tooltip("Home directory"),
            )
            .child(
                button(
                    &format!("{key}-refresh"),
                    "↻",
                    "explorer.refresh",
                    key,
                    busy,
                )
                .tooltip("Refresh · F5"),
            )
            .child(div().flex_1())
            .child(button(
                &format!("{key}-transfer"),
                if side == Side::Local {
                    "Upload →"
                } else {
                    "← Download"
                },
                "explorer.transfer",
                key,
                !transferable
                    || !self.explorer_ready(Side::Local)
                    || !self.explorer_ready(Side::Remote),
            ));
        let address = div()
            .w_full()
            .min_w_0()
            .px_2()
            .flex()
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(path)
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" {
                            this.apply_sftp_explorer_action("explorer.go", key, window, cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(button(
                &format!("{key}-go"),
                "Go",
                "explorer.go",
                key,
                !ready,
            ));
        let filter = div()
            .w_full()
            .min_w_0()
            .px_2()
            .py_1()
            .flex()
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .child(div().flex_1().min_w_0().child(pane.filter.clone()))
            .child(
                button(
                    &format!("{key}-mkdir"),
                    "+ Folder",
                    "explorer.mkdir",
                    key,
                    !ready,
                )
                .tooltip("Create folder"),
            )
            .child(
                button(
                    &format!("{key}-rename"),
                    "Rename",
                    "explorer.rename",
                    key,
                    !ready || selected_count != 1,
                )
                .tooltip("Rename selection · F2"),
            );
        let mut header = div()
            .h(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(theme.muted())
            .border_b_1()
            .border_color(theme.border());
        for (label, sort, width) in [
            ("Name", "name", 0.0),
            ("Size", "size", 76.0),
            ("Type", "", 72.0),
            ("Modified", "modified", 130.0),
            ("Mode", "", 56.0),
        ] {
            let sort_value = match sort {
                "size" => SftpSort::Size,
                "modified" => SftpSort::Modified,
                _ => SftpSort::Name,
            };
            let label = if !sort.is_empty() && pane.view.sort == sort_value {
                format!("{label} {}", if pane.view.descending { "▾" } else { "▴" })
            } else {
                label.into()
            };
            let mut column = div()
                .id(SharedString::from(format!("{key}-column-{sort}-{width}")))
                .px_2()
                .truncate()
                .child(label);
            if width == 0.0 {
                column = column.flex_1().min_w(px(160.0));
            } else {
                column = column.w(px(width)).flex_shrink_0();
            }
            if !sort.is_empty() {
                column = column.cursor_pointer().on_click(move |_, window, cx| {
                    dispatch("explorer.sort", &format!("{key}:{sort}"), window, cx)
                });
            }
            header = header.child(column);
        }
        let entity = cx.entity().downgrade();
        let row_entries = entries.clone();
        let accent = theme.accent();
        let foreground = theme.foreground();
        let muted = theme.muted_foreground();
        let stripe = theme.muted().opacity(0.35);
        let generation = self.sftp_browser_generation;
        let directory = pane.view.directory.clone();
        let menu_open = self.sftp_ui.menu.is_some();
        let rows = uniform_list(format!("sftp-{key}-rows"), count, move |range, _, _| {
            range
                .map(|index| {
                    let entry = &row_entries[index];
                    let name = entry.name.clone();
                    let click_entity = entity.clone();
                    let menu_entity = entity.clone();
                    let menu_name = name.clone();
                    let selection = selected.contains(&name);
                    let drag = FileDrag {
                        side,
                        directory: directory.clone(),
                        generation,
                        names: if selection {
                            row_entries
                                .iter()
                                .filter(|e| selected.contains(&e.name) && !e.symlink)
                                .map(|e| e.name.clone())
                                .collect()
                        } else {
                            vec![entry.name.clone()]
                        },
                    };
                    let mut row = div()
                        .id(SharedString::from(format!("{key}-row-{index}")))
                        .debug_selector(move || format!("sftp-{key}-row-{index}"))
                        .h(px(26.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(foreground)
                        .bg(if selection {
                            accent
                        } else if index % 2 == 0 {
                            stripe
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |style| {
                            if menu_open {
                                style
                            } else {
                                style.bg(accent.opacity(0.5))
                            }
                        })
                        .cursor_pointer()
                        .accessibility(
                            AccessibilityProps::new(Role::Row)
                                .label(entry.name.clone())
                                .selected(selection),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .px_2()
                                .flex()
                                .gap_2()
                                .items_center()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(14.0))
                                        .flex_shrink_0()
                                        .text_color(if entry.directory {
                                            rgb(0xd6b76a).into()
                                        } else {
                                            muted
                                        })
                                        .child(if entry.directory {
                                            "▸"
                                        } else if entry.symlink {
                                            "↗"
                                        } else {
                                            "·"
                                        }),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(entry.name.escape_debug().to_string()),
                                ),
                        )
                        .child(
                            cell(
                                if entry.directory {
                                    "—".into()
                                } else {
                                    format_bytes(entry.size)
                                },
                                76.0,
                            )
                            .text_right(),
                        )
                        .child(
                            cell(
                                if entry.symlink {
                                    "Link"
                                } else if entry.directory {
                                    "Folder"
                                } else {
                                    "File"
                                },
                                72.0,
                            )
                            .text_color(muted),
                        )
                        .child(cell(modified_label(&entry.modified), 130.0).text_color(muted))
                        .child(
                            cell(
                                if entry.permissions.is_empty() {
                                    "—"
                                } else {
                                    &entry.permissions
                                },
                                56.0,
                            )
                            .text_color(muted),
                        )
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            let _ = click_entity.update(cx, |this, cx| {
                                this.explorer_select(
                                    side,
                                    &name,
                                    event.modifiers.shift,
                                    event.modifiers.platform || event.modifiers.control,
                                    window,
                                    cx,
                                );
                                if event.click_count == 2 {
                                    this.explorer_activate(side, window, cx);
                                }
                            });
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            let _ = menu_entity.update(cx, |this, cx| {
                                if !this.sftp_ui.pane(side).view.selected.contains(&menu_name) {
                                    this.explorer_select(
                                        side, &menu_name, false, false, window, cx,
                                    );
                                }
                                this.sftp_ui.menu = Some((side, event.position));
                                this.sftp_ui.menu_focus.focus(window, cx);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        });
                    if !entry.symlink {
                        row = row.on_drag(drag, |payload, _, _, cx| cx.new(|_| payload.clone()));
                    }
                    guic::prelude::Tooltip::new(
                        row,
                        format!(
                            "{}\n{} · {}",
                            entry.name.escape_debug(),
                            format_bytes(entry.size),
                            modified_label(&entry.modified)
                        ),
                    )
                    .id(format!("sftp-{key}-tooltip-{index}"))
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&pane.scroll)
        .flex_1()
        .min_h_0();
        let mut table = div()
            .id(SharedString::from(format!("sftp-{key}-table")))
            .debug_selector(move || format!("sftp-{key}-list"))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_w(px(560.0))
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(rows),
            );
        if count == 0 {
            table = table.child(div().p_3().text_color(muted).child(if busy {
                "Loading directory…"
            } else if !pane.view.filter.is_empty() {
                "No matching files"
            } else {
                "This folder is empty"
            }));
        }
        let mut panel = div()
            .id(SharedString::from(format!("sftp-{key}-pane")))
            .track_focus(&pane.focus)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .border_1()
            .border_color(if self.sftp_ui.active == side {
                theme.primary().opacity(0.6)
            } else {
                theme.border()
            })
            .rounded_sm()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(px(12.0))
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.explorer_key(side, event, window, cx)
            }))
            .child(
                div()
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(theme.muted())
                    .child(if side == Side::Local {
                        "LOCAL FILES"
                    } else {
                        "REMOTE FILES"
                    })
                    .child(
                        div()
                            .text_color(muted)
                            .child(if busy { "Loading…" } else { "" }),
                    ),
            )
            .child(toolbar)
            .child(address)
            .child(filter)
            .child(table);
        if let Some(error) = error {
            panel = panel.child(
                div()
                    .max_h(px(44.0))
                    .overflow_hidden()
                    .px_2()
                    .py_1()
                    .text_color(rgb(0xf28b82))
                    .child(error.clone()),
            );
        }
        panel = panel.child(
            div()
                .h(px(24.0))
                .flex_shrink_0()
                .px_2()
                .border_t_1()
                .border_color(theme.border())
                .flex()
                .items_center()
                .text_color(muted)
                .truncate()
                .child(format!(
                    "{} files · {folders} folders · {}{}",
                    count - folders,
                    format_bytes(total_bytes),
                    if selected_count > 0 {
                        format!("  |  {selected_count} selected")
                    } else {
                        String::new()
                    }
                )),
        );
        panel = panel.on_drop(cx.listener(move |this, payload: &FileDrag, _, cx| {
            if payload.side != side
                && payload.generation == this.sftp_browser_generation
                && payload.directory == this.sftp_ui.pane(payload.side).view.directory
            {
                this.sftp_ui.pane_mut(payload.side).view.selected =
                    payload.names.iter().cloned().collect();
                this.explorer_transfer(payload.side, cx);
            }
        }));
        if side == Side::Remote {
            panel = panel.on_drop(|paths: &gpui::ExternalPaths, window, cx| {
                for path in paths.paths() {
                    dispatch("sftp.upload_path", &path.to_string_lossy(), window, cx);
                }
            });
        }
        panel.into_any_element()
    }

    fn render_sftp_context_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((side, anchor)) = self.sftp_ui.menu else {
            return div().into_any_element();
        };
        let key = side.key();
        let selected_count = self.sftp_ui.pane(side).view.selected.len();
        let transferable = self.explorer_entries(side).iter().any(|entry| {
            self.sftp_ui.pane(side).view.selected.contains(&entry.name) && !entry.symlink
        });
        let busy = self.explorer_busy(side);
        let ready = self.explorer_ready(side);
        let close_menu = cx.listener(move |this, _: &(), window, cx| {
            this.sftp_ui.menu = None;
            this.sftp_ui.pane(side).focus.focus(window, cx);
            cx.notify();
        });
        let menu = GuicMenu::new("sftp-context-menu")
            .items(vec![
                GuicMenuItem::new("explorer.activate", "Open / Transfer")
                    .disabled(selected_count == 0 || busy),
                GuicMenuItem::new(
                    "explorer.transfer",
                    if side == Side::Local {
                        "Upload selection →"
                    } else {
                        "← Download selection"
                    },
                )
                .disabled(!transferable || busy),
                GuicMenuItem::separator(),
                GuicMenuItem::new("explorer.mkdir", "New folder…").disabled(!ready),
                GuicMenuItem::new("explorer.rename", "Rename…")
                    .disabled(selected_count != 1 || busy),
                GuicMenuItem::new("explorer.delete", "Delete…")
                    .danger(true)
                    .disabled(selected_count == 0 || busy),
                GuicMenuItem::separator(),
                GuicMenuItem::new("explorer.copy_path", "Copy path"),
                GuicMenuItem::new("explorer.refresh", "Refresh").disabled(busy),
            ])
            .focusable(self.sftp_ui.menu_focus.clone())
            .on_activate(cx.listener(move |this, action: &SharedString, window, cx| {
                this.apply_sftp_explorer_action(action.as_ref(), key, window, cx);
            }))
            .on_close(move |window, cx| close_menu(&(), window, cx));
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("sftp-menu-dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.sftp_ui.menu = None;
                            this.sftp_ui.pane(side).focus.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            this.sftp_ui.menu = None;
                            this.sftp_ui.pane(side).focus.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(anchored_context_menu(anchor, menu))
            .into_any_element()
    }

    fn render_sftp_queue(&self, cx: &mut Context<Self>) -> AnyElement {
        let browser = self.sftp_browser.as_ref().expect("SFTP browser");
        let theme = guic::tokens::Theme::global(cx);
        let category = |state: &TransferState| match state {
            TransferState::Queued | TransferState::Running => 0,
            TransferState::Failed(_) | TransferState::Cancelled => 1,
            TransferState::Completed => 2,
        };
        let mut counts = [0usize; 3];
        for transfer in browser.transfers.transfers() {
            counts[category(&transfer.state)] += 1;
        }
        let mut tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.0))
            .flex_shrink_0();
        for (index, label) in ["Queue", "Failed / Cancelled", "Completed"]
            .into_iter()
            .enumerate()
        {
            tabs = tabs.child(button(
                &format!("sftp-queue-tab-{index}"),
                format!("{label} ({})", counts[index]),
                "explorer.queue_tab",
                &index.to_string(),
                self.sftp_ui.queue_tab == index,
            ));
        }
        tabs = tabs
            .child(div().flex_1())
            .child(if self.sftp_ui.queue_tab == 2 {
                button(
                    "sftp-clear-completed",
                    "Clear completed",
                    "explorer.clear_completed",
                    "",
                    counts[2] == 0,
                )
            } else {
                button(
                    "sftp-cancel-all",
                    "Cancel all",
                    "explorer.cancel_all",
                    "",
                    counts[0] == 0,
                )
            });
        let header = div()
            .h(px(24.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .bg(theme.muted())
            .text_color(theme.muted_foreground())
            .child(div().flex_1().min_w_0().px_2().child("Local file"))
            .child(cell("", 24.0))
            .child(div().flex_1().min_w_0().px_2().child("Remote file"))
            .child(cell("Size", 76.0).text_right())
            .child(cell("Status / Progress", 180.0))
            .child(cell("", 70.0));
        let mut rows = div().flex().flex_col();
        for transfer in browser
            .transfers
            .transfers()
            .iter()
            .filter(|t| category(&t.state) == self.sftp_ui.queue_tab)
        {
            let (local, remote, direction) = match &transfer.operation {
                SftpOperation::Upload { local, remote }
                | SftpOperation::UploadDirectory { local, remote } => {
                    (local.display().to_string(), remote.as_str().to_owned(), "→")
                }
                SftpOperation::Download { local, remote }
                | SftpOperation::DownloadDirectory { local, remote } => (
                    transfer
                        .download_destination
                        .as_ref()
                        .unwrap_or(local)
                        .display()
                        .to_string(),
                    remote.as_str().to_owned(),
                    "←",
                ),
                _ => continue,
            };
            let directory = matches!(
                transfer.operation,
                SftpOperation::UploadDirectory { .. } | SftpOperation::DownloadDirectory { .. }
            );
            let status = match &transfer.state {
                TransferState::Running
                    if directory
                        && !transfer.directory_progress.planned.load(Ordering::Acquire) =>
                {
                    "Scanning folder…".into()
                }
                TransferState::Running if directory => format!(
                    "{}/{} files · {}/s",
                    transfer
                        .directory_progress
                        .completed_files
                        .load(Ordering::Acquire),
                    transfer
                        .directory_progress
                        .total_files
                        .load(Ordering::Acquire),
                    format_bytes(transfer.speed_bytes_per_second)
                ),
                TransferState::Queued => "Queued".into(),
                TransferState::Running => format!(
                    "{} · {}/s{}",
                    format_bytes(transfer.bytes_done),
                    format_bytes(transfer.speed_bytes_per_second),
                    transfer
                        .eta
                        .map_or(String::new(), |eta| format!(" · {}s left", eta.as_secs()))
                ),
                TransferState::Completed => "Completed".into(),
                TransferState::Cancelled
                    if directory
                        && transfer
                            .directory_progress
                            .root_created
                            .load(Ordering::Acquire) =>
                {
                    "Cancelled · partial folder kept".into()
                }
                TransferState::Cancelled => "Cancelled".into(),
                TransferState::Failed(_)
                    if directory
                        && transfer
                            .directory_progress
                            .root_created
                            .load(Ordering::Acquire) =>
                {
                    "Failed · partial folder kept".into()
                }
                TransferState::Failed(_) => "Failed".into(),
            };
            let progress = transfer.bytes_total.map_or(0.0, |total| {
                if total == 0 {
                    1.0
                } else {
                    (transfer.bytes_done as f32 / total as f32).clamp(0.0, 1.0)
                }
            });
            let id = transfer.id.to_string();
            let action = if category(&transfer.state) == 0 {
                button(
                    &format!("sftp-cancel-{id}"),
                    "Cancel",
                    "sftp.cancel",
                    &id,
                    false,
                )
            } else {
                button(
                    &format!("sftp-retry-{id}"),
                    "Retry",
                    "sftp.retry",
                    &id,
                    transfer.state == TransferState::Completed
                        || self.sftp_cancellations.contains_key(&transfer.id),
                )
            };
            rows = rows.child(
                div()
                    .h(px(30.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border().opacity(0.4))
                    .child(
                        guic::prelude::Tooltip::new(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .truncate()
                                .child(local.clone()),
                            local,
                        )
                        .id(format!("transfer-local-{id}")),
                    )
                    .child(cell(direction, 24.0).px_0().text_center())
                    .child(
                        guic::prelude::Tooltip::new(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .truncate()
                                .child(remote.clone()),
                            remote,
                        )
                        .id(format!("transfer-remote-{id}")),
                    )
                    .child(
                        cell(transfer.bytes_total.map_or("—".into(), format_bytes), 76.0)
                            .text_right(),
                    )
                    .child(
                        guic::prelude::Tooltip::new(
                            div()
                                .w(px(180.0))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().truncate().child(status.clone()))
                                .child(div().h(px(3.0)).w_full().bg(theme.muted()).child(
                                    div().h_full().w(relative(progress)).bg(theme.primary()),
                                )),
                            status,
                        )
                        .id(format!("transfer-progress-{id}")),
                    )
                    .child(div().w(px(70.0)).flex_shrink_0().child(
                        if transfer.state == TransferState::Completed {
                            div().into_any_element()
                        } else {
                            action.into_any_element()
                        },
                    )),
            );
            if let TransferState::Failed(error) = &transfer.state {
                rows = rows.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(theme.danger())
                        .child(error.clone()),
                );
            }
            if self.sftp_download_destinations.contains_key(&transfer.id)
                && matches!(
                    transfer.state,
                    TransferState::Failed(_) | TransferState::Cancelled
                )
            {
                rows = rows.child(div().flex().justify_end().child(button(
                    &format!("sftp-cleanup-{id}"),
                    "Discard partial download",
                    "sftp.cleanup",
                    &id,
                    self.sftp_cancellations.contains_key(&transfer.id),
                )));
            }
        }
        if counts[self.sftp_ui.queue_tab] == 0 {
            rows = rows.child(
                div()
                    .px_2()
                    .py_2()
                    .text_color(theme.muted_foreground())
                    .child(match self.sftp_ui.queue_tab {
                        0 => "No pending transfers. Select files or folders, then upload or download.",
                        1 => "No failed or cancelled transfers.",
                        _ => "No completed transfers yet.",
                    }),
            );
        }
        div()
            .h(px(150.0))
            .min_h(px(90.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .text_size(px(12.0))
            .gap_1()
            .child(tabs)
            .child(
                div()
                    .id("sftp-queue-horizontal")
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .min_w(px(700.0))
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(header)
                            .child(
                                div()
                                    .id("sftp-transfer-list")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(rows),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_sftp_browser(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(browser) = &self.sftp_browser else {
            return div().into_any_element();
        };
        let theme = guic::tokens::Theme::global(cx).clone();
        let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let sink = bounds.clone();
        let panels = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(
                canvas(move |bounds, _, _| sink.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                div()
                    .flex_grow(self.sftp_ui.split)
                    .flex_basis(px(0.0))
                    .min_w_0()
                    .h_full()
                    .flex()
                    .child(self.render_explorer_pane(Side::Local, cx)),
            )
            .child(
                div()
                    .id("sftp-pane-divider")
                    .w(px(7.0))
                    .flex_shrink_0()
                    .h_full()
                    .cursor_col_resize()
                    .hover(|style| style.bg(theme.primary().opacity(0.4)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sftp_ui.split_dragging = true;
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(
                div()
                    .flex_grow(1.0 - self.sftp_ui.split)
                    .flex_basis(px(0.0))
                    .min_w_0()
                    .h_full()
                    .flex()
                    .child(self.render_explorer_pane(Side::Remote, cx)),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if this.sftp_ui.split_dragging
                    && event.dragging()
                    && let Some(bounds) = bounds.get()
                {
                    let width = f32::from(bounds.size.width);
                    let min = (300.0 / width).min(0.45);
                    this.sftp_ui.split = (f32::from(event.position.x - bounds.origin.x) / width)
                        .clamp(min, 1.0 - min);
                    cx.notify();
                } else {
                    this.sftp_ui.split_dragging = false;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.sftp_ui.split_dragging = false),
            );
        let card = div().id("native-sftp-browser").track_focus(&self.sftp_focus).debug_selector(|| "sftp-browser-card".into())
            .accessibility(AccessibilityProps::new(Role::Dialog).label("SFTP file explorer"))
            .size_full().min_w_0().min_h_0().p_3().border_1().border_color(theme.border()).rounded_lg().bg(theme.background()).overflow_hidden().flex().flex_col().gap_2()
            .child(div().h(px(32.0)).flex_shrink_0().flex().items_center().gap_2()
                .child(div().flex_1().min_w_0().truncate().child(format!("SFTP  /  {}", browser.profile_label)))
                .child(button("sftp-hidden", if browser.show_hidden { "Hide dotfiles" } else { "Show dotfiles" }, "sftp.hidden", "", false))
                .child(button("sftp-decision", format!("Conflict: {}", transfer_decision_label(browser.transfer_decision)), "sftp.decision", "", false))
                .child(button("sftp-terminal", "Terminal", "sftp.terminal", "", false))
                .child(button("sftp-close", "Close", "explorer.close", "", false).tooltip("Close SFTP and cancel active transfers")))
            .child(panels)
            .child(self.render_sftp_queue(cx))
            .child(div().h(px(18.0)).flex_shrink_0().text_size(px(11.0)).text_color(theme.muted_foreground()).truncate()
                .child("Double-click / Enter: open folder or transfer file  ·  Shift / Ctrl / ⌘: select multiple  ·  F2: rename  ·  F5: refresh  ·  Right-click: actions"));
        let portal = guic::core::overlay_portal(
            guic::core::FocusTrap::new(
                "sftp-browser-focus-trap",
                div()
                    .absolute()
                    .inset_0()
                    .p_2()
                    .flex()
                    .bg(theme.foreground().opacity(0.22))
                    .child(card)
                    .child(self.render_sftp_context_menu(cx)),
            ),
            guic::core::OverlayPriority::MODAL,
        );
        guic::core::OverlayFocus::new("sftp-browser-focus", portal)
            .autofocus(Some(self.sftp_ui.local.focus.clone()))
            .into_any_element()
    }
}

impl TerminalWorkspace {
    pub(super) fn commit_local_sftp_prompt(&mut self, prompt: SftpPrompt, cx: &mut Context<Self>) {
        let operation = match prompt {
            SftpPrompt::LocalCreateDirectory(parent) => {
                sftp_explorer::local_child(&parent, &self.sftp_value)
                    .map(sftp_explorer::LocalOperation::Create)
            }
            SftpPrompt::LocalRename(from) => from
                .parent()
                .ok_or_else(|| anyhow::anyhow!("Cannot rename a filesystem root"))
                .and_then(|parent| sftp_explorer::local_child(parent, &self.sftp_value))
                .map(|to| sftp_explorer::LocalOperation::Rename { from, to }),
            _ => return,
        };
        match operation {
            Ok(operation) => self.run_local_sftp_operation(operation, cx),
            Err(error) => {
                if let Some(browser) = &mut self.sftp_browser {
                    browser.local_error = Some(error.to_string());
                }
                cx.notify();
            }
        }
    }
    pub(super) fn run_local_sftp_operation(
        &mut self,
        operation: sftp_explorer::LocalOperation,
        cx: &mut Context<Self>,
    ) {
        if let Some(browser) = &mut self.sftp_browser {
            browser.local_busy = true;
            browser.local_request = browser.local_request.wrapping_add(1);
        }
        let generation = self.sftp_browser_generation;
        let task = cx
            .background_executor()
            .spawn(async move { operation.run() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.sftp_browser_generation != generation {
                    return;
                }
                this.refresh_sftp_local(cx);
                match result {
                    Ok(()) => {}
                    Err(error) => {
                        if let Some(browser) = &mut this.sftp_browser {
                            browser.local_error = Some(error.to_string());
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::TransferDecision;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn completed_file_download_cleans_staging_before_automatic_listing(cx: &mut TestAppContext) {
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
        for decision in [
            TransferDecision::Rename,
            TransferDecision::Overwrite,
            TransferDecision::Resume,
        ] {
            workspace.update(cx, |workspace, cx| {
                let mut browser =
                    SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                        .expect("browser");
                browser.home_resolved = true;
                browser.local_error = Some("old listing error".into());
                let directory = Arc::new(
                    tempfile::Builder::new()
                        .prefix(".muxt-transfer-")
                        .tempdir_in(root.path())
                        .expect("staging"),
                );
                let staging_path = directory.path().to_owned();
                let partial = directory.path().join("payload");
                fs::write(&partial, "downloaded contents").expect("payload");
                let destination = DownloadDestination {
                    path: root.path().join("downloaded.txt"),
                    directory,
                };
                let id = browser
                    .transfers
                    .enqueue_with_destination(
                        SftpOperation::Download {
                            remote: RemotePath::parse("/downloaded.txt").expect("remote"),
                            local: partial,
                        },
                        decision,
                        Some(19),
                        Some(destination.path.clone()),
                    )
                    .expect("queue");
                browser.transfers.start(id, Instant::now());
                workspace.sftp_browser = Some(browser);
                workspace
                    .sftp_download_destinations
                    .insert(id, destination.clone());
                workspace.finish_sftp_transfer(
                    id,
                    Ok(String::new()),
                    decision,
                    Some(destination),
                    cx,
                );
                assert!(
                    !staging_path.exists(),
                    "staging must be removed before the listing task starts"
                );
            });
            cx.run_until_parked();
            workspace.update(cx, |workspace, _| {
                let browser = workspace.sftp_browser.as_ref().expect("browser");
                assert!(!browser.local_busy);
                assert!(browser.local_error.is_none());
                assert!(
                    browser
                        .local_entries
                        .iter()
                        .any(|entry| entry.name == "downloaded.txt")
                );
                assert!(
                    !browser
                        .local_entries
                        .iter()
                        .any(|entry| entry.name.starts_with(".muxt-transfer-"))
                );
                assert_eq!(
                    browser.transfers.transfers()[0].state,
                    TransferState::Completed
                );
            });
        }
        workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
    }

    #[gpui::test]
    fn folder_prompt_stays_above_both_explorer_panes(cx: &mut TestAppContext) {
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
        workspace.update(cx, |this, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            this.sftp_browser = Some(browser);
            this.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        for side in [Side::Remote, Side::Local] {
            let button = cx
                .debug_bounds(&format!("guic-button-{}-mkdir", side.key()))
                .expect("folder button");
            cx.simulate_click(button.center(), Modifiers::none());
            let browser = cx
                .debug_bounds("sftp-browser-card")
                .expect("explorer behind prompt");
            let prompt = cx.debug_bounds("guic-dialog-card").expect("name prompt");
            assert!(browser.contains(&prompt.center()));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.simulate_input("new-folder");
            workspace.update(cx, |this, _| assert_eq!(this.sftp_value, "new-folder"));
            if side == Side::Remote {
                let close = cx
                    .debug_bounds("guic-button-sftp-close")
                    .expect("explorer close button");
                cx.simulate_click(close.center(), Modifiers::none());
                assert!(cx.debug_bounds("guic-button-Create").is_some());
                cx.simulate_keystrokes("escape");
            } else {
                let create = cx.debug_bounds("guic-button-Create").expect("create");
                cx.simulate_click(create.center(), Modifiers::none());
                cx.run_until_parked();
                assert!(root.path().join("new-folder").is_dir());
            }
            assert!(cx.debug_bounds("guic-dialog-card").is_none());
            assert!(cx.debug_bounds("sftp-browser-card").is_some());
            cx.update(|window, cx| {
                assert!(
                    workspace
                        .read(cx)
                        .sftp_ui
                        .pane(side)
                        .focus
                        .is_focused(window)
                )
            });
        }
        workspace.update(cx, |this, _| this.terminate_all_sessions());
    }

    #[gpui::test]
    fn delete_selection_requires_confirmation_and_cancel_preserves_files(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture");
        fs::create_dir_all(root.path().join("folder/nested")).expect("folder");
        fs::write(root.path().join("file.txt"), "keep").expect("file");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            browser.local_entries = sftp::read_local_directory(root.path()).expect("listing");
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(Side::Local, cx);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        let row = cx.debug_bounds("sftp-local-row-0").expect("folder row");
        cx.simulate_click(row.center(), Modifiers::none());
        cx.simulate_keystrokes("shift-down delete");
        workspace.update(cx, |workspace, _| {
            assert!(matches!(&workspace.pending_confirmation, Some(PendingConfirmation::DeleteLocal(items)) if items.len() == 2));
            assert!(root.path().join("folder/nested").exists());
            assert!(root.path().join("file.txt").exists());
        });
        assert!(cx.debug_bounds("sftp-browser-card").is_some());
        // Cancel through the actual dialog's secondary button.
        let cancel = cx
            .debug_bounds("guic-button-Cancel")
            .expect("cancel button");
        cx.simulate_click(cancel.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(workspace.pending_confirmation.is_none());
            assert!(root.path().join("file.txt").exists());
        });
        cx.simulate_keystrokes("delete");
        let confirm = cx
            .debug_bounds("guic-button-Delete")
            .expect("delete button");
        cx.simulate_click(confirm.center(), Modifiers::none());
        cx.run_until_parked();
        workspace.update(cx, |workspace, _| {
            assert!(workspace.pending_confirmation.is_none());
            assert!(!root.path().join("folder").exists());
            assert!(!root.path().join("file.txt").exists());
            let browser = workspace.sftp_browser.as_ref().expect("browser");
            assert!(browser.local_error.is_none());
            assert!(
                !browser
                    .local_entries
                    .iter()
                    .any(|entry| entry.name == "folder" || entry.name == "file.txt")
            );
            workspace.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn folder_selection_queues_recursive_upload_and_download(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("fixture root");
        fs::create_dir(root.path().join("folder")).expect("fixture folder");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("missing-profile".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            browser.local_entries = sftp::read_local_directory(root.path()).expect("listing");
            browser.entries = browser.local_entries.clone();
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(Side::Local, cx);
            workspace.sync_sftp_explorer(Side::Remote, cx);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        for (row, button) in [
            ("sftp-local-row-0", "guic-button-local-transfer"),
            ("sftp-remote-row-0", "guic-button-remote-transfer"),
        ] {
            let bounds = cx.debug_bounds(row).expect("folder row");
            cx.simulate_click(bounds.center(), Modifiers::none());
            let bounds = cx.debug_bounds(button).expect("transfer button");
            cx.simulate_click(bounds.center(), Modifiers::none());
        }
        workspace.update(cx, |workspace, _| {
            let browser = workspace.sftp_browser.as_ref().expect("browser");
            let operations = browser
                .transfers
                .transfers()
                .iter()
                .map(|transfer| &transfer.operation)
                .collect::<Vec<_>>();
            assert_eq!(operations.len(), 2);
            assert!(matches!(
                operations[0],
                SftpOperation::UploadDirectory { .. }
            ));
            assert!(matches!(
                operations[1],
                SftpOperation::DownloadDirectory { .. }
            ));
            assert!(workspace.sftp_download_destinations.is_empty());
            workspace.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn context_menu_dismisses_outside_without_selecting_underlying_rows(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("context menu test fixture");
        fs::write(root.path().join("first.txt"), "one").expect("context menu test fixture");
        fs::write(root.path().join("second.txt"), "two").expect("context menu test fixture");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("context menu test fixture");
            browser.home_resolved = true;
            browser.local_entries =
                sftp::read_local_directory(root.path()).expect("context menu test fixture");
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(Side::Local, cx);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        let first = cx
            .debug_bounds("sftp-local-row-0")
            .expect("context menu test fixture");
        let second = cx
            .debug_bounds("sftp-local-row-1")
            .expect("context menu test fixture");
        for dismiss in [0, 1, 2] {
            cx.simulate_mouse_down(first.center(), MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(first.center(), MouseButton::Right, Modifiers::none());
            assert!(
                cx.debug_bounds("guic-menu-sftp-context-menu-item-0")
                    .is_some()
            );
            if dismiss == 1 {
                cx.simulate_keystrokes("escape");
            } else if dismiss == 2 {
                let card = cx
                    .debug_bounds("sftp-browser-card")
                    .expect("context menu test fixture");
                cx.simulate_click(
                    gpui::point(card.left() + px(20.0), card.bottom() - px(15.0)),
                    Modifiers::none(),
                );
            } else {
                cx.simulate_click(
                    gpui::point(second.left() + px(5.0), second.center().y),
                    Modifiers::none(),
                );
            }
            workspace.update(cx, |workspace, _| {
                assert!(workspace.sftp_ui.menu.is_none());
                assert_eq!(
                    workspace
                        .sftp_ui
                        .local
                        .view
                        .selected
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>(),
                    ["first.txt"]
                );
            });
        }
        cx.simulate_mouse_down(first.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(first.center(), MouseButton::Right, Modifiers::none());
        let copy = cx
            .debug_bounds("guic-menu-sftp-context-menu-item-7")
            .expect("context menu test fixture");
        cx.simulate_click(copy.center(), Modifiers::none());
        workspace.update(cx, |workspace, _| {
            assert!(workspace.sftp_ui.menu.is_none());
            workspace.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn explorer_virtualizes_rows_and_supports_keyboard_range_selection(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("test directory");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            browser.local_entries = (0..10_000)
                .map(|index| sftp::SftpEntry {
                    name: format!("file-{index:05}.txt"),
                    directory: false,
                    symlink: false,
                    size: index,
                    modified: "1754642761".into(),
                    permissions: "0644".into(),
                })
                .collect();
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(Side::Local, cx);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            cx.notify();
        });
        let first = cx
            .debug_bounds("sftp-local-row-0")
            .expect("first row rendered");
        assert_eq!(first.size.height, px(26.0));
        assert!(
            cx.debug_bounds("sftp-local-row-9999").is_none(),
            "offscreen rows should not be rendered"
        );
        cx.simulate_click(first.center(), Modifiers::none());
        cx.simulate_keystrokes("shift-down");
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.sftp_ui.local.view.selected.len(), 2)
        });
        cx.simulate_keystrokes("end");
        assert!(
            cx.debug_bounds("sftp-local-row-9999").is_some(),
            "keyboard navigation should scroll into view"
        );
        workspace.update(cx, |workspace, cx| {
            assert_eq!(
                workspace.sftp_ui.local.view.cursor.as_deref(),
                Some("file-09999.txt")
            );
            workspace.sftp_ui.local.view.filter = "file-00000".into();
            let entries = workspace.explorer_entries(Side::Local);
            workspace.sftp_ui.local.view.retain_visible(&entries);
            assert!(workspace.sftp_ui.local.view.selected.is_empty());
            workspace.terminate_all_sessions();
            cx.notify();
        });
    }

    #[gpui::test]
    fn resized_panes_keep_navigation_controls_inside_the_window(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("test directory");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.home_resolved = true;
            browser.entries = (0..50)
                .map(|i| sftp::SftpEntry {
                    name: format!("{i}-{}", "long-name".repeat(30)),
                    directory: false,
                    symlink: false,
                    permissions: "0644".into(),
                    modified: "1754642761".into(),
                    size: 1234,
                })
                .collect();
            browser.local_entries = browser.entries.clone();
            workspace.sftp_browser = Some(browser);
            workspace.info_dialog = Some(InfoDialog::SftpBrowser);
            workspace.sftp_ui.split = 0.6;
            cx.notify();
        });
        for width in [1280.0, 1024.0, 800.0] {
            cx.simulate_resize(size(px(width), px(700.0)));
            let card = cx.debug_bounds("sftp-browser-card").expect("card");
            for selector in [
                "guic-button-remote-go",
                "guic-button-remote-transfer",
                "guic-button-remote-rename",
            ] {
                let button = cx.debug_bounds(selector).expect("control");
                assert!(
                    button.right() <= card.right(),
                    "{selector} overflows at {width}: {button:?}, {card:?}"
                );
            }
        }
        workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
    }

    #[gpui::test]
    fn failed_local_navigation_keeps_the_previous_directory_and_listing(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let root = tempfile::tempdir().expect("test directory");
        fs::write(root.path().join("keep.txt"), "contents").expect("fixture");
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
        workspace.update(cx, |workspace, cx| {
            let mut browser =
                SftpBrowserState::new("test".into(), "Test".into(), root.path().into())
                    .expect("browser");
            browser.local_entries =
                sftp::read_local_directory(&browser.local_path).expect("listing");
            workspace.sftp_browser = Some(browser);
            workspace.sync_sftp_explorer(Side::Local, cx);
            workspace.sftp_ui.local.path = path_input(
                Side::Local,
                &root.path().join("does-not-exist").display().to_string(),
                cx,
            );
            workspace.explorer_go(
                Side::Local,
                root.path().join("does-not-exist").display().to_string(),
                cx,
            );
        });
        cx.run_until_parked();
        workspace.update(cx, |workspace, cx| {
            let browser = workspace.sftp_browser.as_ref().expect("browser");
            assert_eq!(
                browser.local_path,
                root.path().canonicalize().expect("root")
            );
            assert!(browser.local_error.is_some());
            assert_eq!(
                workspace.sftp_ui.local.path.read(cx).current_value(),
                browser.local_path.display().to_string()
            );
            assert!(
                browser
                    .local_entries
                    .iter()
                    .any(|entry| entry.name == "keep.txt")
            );
            workspace.terminate_all_sessions();
        });
    }
}
