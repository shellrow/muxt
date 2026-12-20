//! Keyboard shortcuts and application menus.
use super::CommandAvailability;
use super::dispatch::command_is_available;
use crate::commands::{InvokeCommand, WorkspaceCommand};
use crate::settings::{AppSettings, SshProfile};
use gpui::{App, KeyBinding, Menu as AppMenu, MenuItem as AppMenuItem, OsAction};
#[cfg(windows)]
use guic::prelude::MenuItem as GuicMenuItem;
use muxt_terminal::TerminalShellProfile;

pub(super) fn apply_workspace_key_bindings(settings: &AppSettings, cx: &mut App) {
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

pub(super) fn configured_key_bindings(settings: &AppSettings) -> Vec<KeyBinding> {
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
pub(super) fn in_window_menu_items(items: &[AppMenuItem]) -> Vec<GuicMenuItem> {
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

pub(super) fn application_menus(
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
