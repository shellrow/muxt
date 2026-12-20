//! Command availability, execution, and the command palette.
use super::bindings::application_menus;
use super::clipboard::validated_http_url;
use super::layout::find_stack;
use super::shell::{discover_tmux_sessions, valid_tmux_session_name};
use super::*;
use crate::commands::AvailabilityRequirement;
use guic::prelude::CommandPaletteItem;

impl TerminalWorkspace {
    pub(super) fn command_availability(&self) -> CommandAvailability {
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

    pub(super) fn refresh_application_menus(&self, cx: &mut Context<Self>) {
        cx.set_menus(application_menus(
            self.command_availability(),
            &self.settings,
            &self.shell_profiles,
            &self.ssh_profiles,
        ));
    }

    pub(super) fn execute_command(
        &mut self,
        command_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            WorkspaceCommand::OpenLocalFiles => self.open_file_explorer(window, cx),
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

    pub(super) fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn dismiss_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        if let Some(pane) = self.active_pane() {
            window.focus(&pane.focus, cx);
        }
        cx.notify();
    }
}

pub(super) fn command_palette_items(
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

pub(super) fn command_is_available(command: WorkspaceCommand, state: CommandAvailability) -> bool {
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
