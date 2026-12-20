//! Terminal output updates, input routing, selection, and focus.
use super::layout::find_tab_stack;
use super::panes::{reported_terminal_title, windows_shell_label};
use super::remote::{classify_remote_output, reconnect_delay_for};
use super::render::status_is_actionable;
use super::shell::spawn_shell;
use super::*;
use muxt_terminal::{
    TerminalExitStatus, TerminalProcessStatus, TerminalReaderStatus, terminal_focus_event_bytes,
};

impl TerminalWorkspace {
    pub(super) fn focus_active_terminal_if_unobstructed(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn focus_active_terminal_next_frame(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keep key bindings reachable between dismissal and the next layout pass.
        self.focus_active_terminal_if_unobstructed(window, cx);
        cx.on_next_frame(window, |this, window, cx| {
            this.focus_active_terminal_if_unobstructed(window, cx);
        });
    }

    pub(super) fn clear_terminal(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn refresh_output(&mut self, cx: &mut Context<Self>) {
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
                    Ok((session, ssh_launch)) => {
                        pane.ssh_launch = ssh_launch;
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

    pub(super) fn write_input(&mut self, input: &PaneInput, cx: &mut Context<Self>) {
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

    pub(super) fn update_selection(&mut self, payload: &PaneSelection, cx: &mut Context<Self>) {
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

    pub(super) fn scroll_viewport(&mut self, payload: &PaneScroll, cx: &mut Context<Self>) {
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

    pub(super) fn resize_pane(&mut self, payload: &PaneResize, cx: &mut Context<Self>) {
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

    pub(super) fn ensure_focus_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
