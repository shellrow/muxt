use super::*;
#[cfg(windows)]
use crate::workspace::bindings::{application_menus, in_window_menu_items};
#[cfg(windows)]
use crate::workspace::header::windows_caption_drag;
use crate::workspace::render::needs_client_titlebar;
#[cfg(target_os = "macos")]
use crate::workspace::windows::open_workspace_window;
#[cfg(windows)]
use crate::workspace::windows::window_bounds_in_visible_area;
#[cfg(target_os = "macos")]
use crate::workspace::workspace_storage::{acquire_workspace_lock, read_workspace_snapshot_from};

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
