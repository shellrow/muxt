//! Workspace snapshots, restoration, autosave, and shutdown persistence.
use super::layout::normalize_legacy_split_ratios;
use super::panes::{reported_terminal_title, terminal_title};
use super::workspace_storage::{
    acquire_workspace_lock, configured_startup_directory, current_working_directory,
    independent_window_snapshot_path, read_workspace_snapshot_from, validate_workspace_snapshot,
    write_workspace_snapshot_to,
};
use super::*;
use muxt_terminal::TerminalProcessStatus;

impl TerminalWorkspace {
    pub(super) fn snapshot(&self) -> TerminalWorkspaceSnapshot {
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

    pub(super) fn restore_snapshot(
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
                        ssh_launch: None,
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

    pub(super) fn save_workspace(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn persist_all_before_quit(&mut self, cx: &mut Context<Self>) -> bool {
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

    pub(super) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.persist_before_close(cx) {
            #[cfg(target_os = "macos")]
            cx.set_global(LastClosedWorkspace(self.snapshot_path.clone()));
            window.remove_window();
        }
    }

    pub(super) fn persist_before_close(&mut self, cx: &mut Context<Self>) -> bool {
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

    pub(super) fn restore_saved_workspace(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn reset_workspace(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn mark_structure_changed(&mut self) {
        self.autosave_deadline =
            Some(Instant::now() + Duration::from_millis(self.settings.autosave_delay_ms));
    }

    pub(super) fn autosave_if_due(&mut self) -> bool {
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
}

fn pane_lifecycle_snapshot(status: TerminalTabStatus) -> TerminalPaneLifecycleSnapshot {
    match status.lifecycle {
        TerminalProcessStatus::Running => TerminalPaneLifecycleSnapshot::Running,
        TerminalProcessStatus::Exited(exit) => {
            TerminalPaneLifecycleSnapshot::Exited { code: exit.code }
        }
    }
}

pub(super) fn pane_snapshot(pane: &TerminalPane) -> TerminalPaneSnapshot {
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
