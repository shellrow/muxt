use super::*;
use crate::workspace::bindings::{
    application_menus, apply_workspace_key_bindings, configured_key_bindings,
};
use crate::workspace::dispatch::{command_is_available, command_palette_items};
use crate::workspace::preferences::configured_theme;
use gpui::MenuItem as AppMenuItem;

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
                .all(|binding| { binding.keystrokes()[0].modifiers() != &Modifiers::control() }),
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
    let (workspace, cx) =
        cx.add_window_view(|_, cx| TerminalWorkspace::new(settings, None, snapshot.clone(), cx));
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
