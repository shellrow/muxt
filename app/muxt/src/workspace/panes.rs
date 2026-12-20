//! Pane creation, session lifecycle, and launch confirmation.
use super::layout::find_stack;
use super::shell::spawn_shell;
use super::snapshots::pane_snapshot;
use super::workspace_storage::{configured_startup_directory, current_working_directory};
use super::*;
use guic::prelude::DockPlacement;

impl TerminalWorkspace {
    pub(super) fn create_pane(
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
        let (session, ssh_launch, status, lifecycle) = match session {
            Ok((session, ssh_launch)) => (
                Some(session),
                ssh_launch,
                TerminalTabStatus::running(),
                PaneLifecycle::Idle,
            ),
            Err(error) => {
                model
                    .borrow_mut()
                    .write(&format!("failed to start shell `{shell}`: {error}\r\n"));
                (
                    None,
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
            ssh_launch,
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

    pub(super) fn terminate_all_sessions(&mut self) {
        for pane in &mut self.panes {
            if let Some(session) = &mut pane.session {
                let _ = session.terminate();
            }
        }
    }

    pub(super) fn add_terminal(
        &mut self,
        shell: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.clone())
            .or_else(|| configured_startup_directory(&self.settings));
        self.add_terminal_in_directory(shell, directory, window, cx);
    }

    pub(super) fn add_terminal_in_directory(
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

    pub(super) fn terminate_active(&mut self, cx: &mut Context<Self>) {
        self.close_active_session(false, cx);
    }

    pub(super) fn force_close_active(&mut self, cx: &mut Context<Self>) {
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
            session.restart().map(|()| {
                // Restart reuses the original command, even if the profile was edited.
                pane.ssh_launch = pane.ssh_launch.as_deref().cloned().map(Arc::new);
            })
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
            .map(|(session, ssh_launch)| {
                pane.ssh_launch = ssh_launch;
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

    pub(super) fn close_pane(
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

    pub(super) fn close_pane_now(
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

    pub(super) fn pane_requires_close_confirmation(&self, pane: &TerminalPane) -> bool {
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

    pub(super) fn active_pane(&self) -> Option<&TerminalPane> {
        self.panes
            .iter()
            .find(|pane| pane.id == self.active_pane_id)
    }

    pub(super) fn launch_target(&self, command: WorkspaceCommand) -> Option<(&str, &str)> {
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

    pub(super) fn confirm_pane_launch(&self, shell: &str) -> bool {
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

    pub(super) fn launch_pane(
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
}

pub(super) fn windows_shell_label(
    shell: &str,
    profiles: &[TerminalShellProfile],
) -> Option<SharedString> {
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

pub(super) fn terminal_title(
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

pub(super) fn reported_terminal_title(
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

pub(super) fn pane_status_label(lifecycle: &PaneLifecycle, status: TerminalTabStatus) -> String {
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

pub(super) fn close_requires_confirmation(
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

pub(super) fn pane_is_elevated(pane: &TerminalPane, ssh_profiles: &[SshProfile]) -> bool {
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
