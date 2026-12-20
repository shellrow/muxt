//! Confirmation prompts, information dialogs, and reports.
use super::clipboard::paste_preview;
use super::shell::find_executable;
use super::workspace_storage::settings_path;
use super::*;

impl TerminalWorkspace {
    pub(super) fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn render_confirmation(&self, cx: &mut Context<Self>) -> AnyElement {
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
                PendingConfirmation::OpenSftp(profile) => Some(if profile.use_ssh_config {
                    format!("OpenSSH alias “{}”", profile.id.escape_debug())
                } else if profile.inherit_ssh_port {
                    profile.destination().escape_debug().to_string()
                } else {
                    format!(
                        "{} (port {})",
                        profile.destination().escape_debug(),
                        profile.port
                    )
                }),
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
                PendingConfirmation::OpenSftp(_) => (
                    "Open SFTP explorer?",
                    "Muxt will start a separate SFTP connection using this SSH profile. Password prompts are unavailable.",
                    "Open SFTP",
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
                            PendingConfirmation::OpenSftp(launch) => {
                                this.confirm_ssh_explorer(&launch, window, cx);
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

    pub(super) fn render_prompt(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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

    pub(super) fn render_info_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
            "Muxt {}\nplatform: {} {}\nactive shell/profile: {}\npanes: {}\nOpenSSH ssh: {}\nOpenSSH sftp: {}\nfont request: {} {}pt weight {} line-height {}% ligatures {}\nfont fallback policy: installed platform monospace fallback with per-glyph shaping fallback\nsettings: {}\nworkspace snapshot: {}\ndebug logging: {}\ndiagnostic log: {}",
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
