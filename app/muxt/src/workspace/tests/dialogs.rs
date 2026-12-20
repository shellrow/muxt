use super::*;
use crate::workspace::preferences::configured_theme;

fn relative_luminance(color: gpui::Hsla) -> f32 {
    let color = color.to_rgb();
    let linear = |component: f32| {
        if component <= 0.04045 {
            component / 12.92
        } else {
            ((component + 0.055) / 1.055).powf(2.4)
        }
    };
    linear(color.r) * 0.2126 + linear(color.g) * 0.7152 + linear(color.b) * 0.0722
}

fn contrast_ratio(first: gpui::Hsla, second: gpui::Hsla) -> f32 {
    let foreground = first.to_rgb();
    let background = second.to_rgb();
    let composed = gpui::Rgba {
        r: foreground.r * foreground.a + background.r * (1.0 - foreground.a),
        g: foreground.g * foreground.a + background.g * (1.0 - foreground.a),
        b: foreground.b * foreground.a + background.b * (1.0 - foreground.a),
        a: 1.0,
    };
    let first = relative_luminance(composed.into());
    let second = relative_luminance(second);
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

#[test]
fn built_in_themes_keep_terminal_text_at_accessible_contrast() {
    for preference in [
        ThemePreference::Light,
        ThemePreference::Dark,
        ThemePreference::HighContrastLight,
        ThemePreference::HighContrastDark,
    ] {
        let theme = configured_theme(preference);
        assert!(
            contrast_ratio(theme.foreground(), theme.background()) >= 4.5,
            "{preference:?} foreground must meet WCAG AA text contrast"
        );
        for surface in [theme.background(), theme.muted()] {
            let contrast = contrast_ratio(theme.muted_foreground(), surface);
            assert!(
                contrast >= 4.5,
                "{preference:?} secondary text contrast: {contrast}"
            );
        }
        eprintln!(
            "{preference:?}: foreground={:.2}, secondary/placeholder={:.2}, secondary on muted={:.2}, disabled foreground={:.2}",
            contrast_ratio(theme.foreground(), theme.background()),
            contrast_ratio(theme.muted_foreground(), theme.background()),
            contrast_ratio(theme.muted_foreground(), theme.muted()),
            contrast_ratio(theme.foreground().opacity(0.45), theme.background())
        );
    }
}

#[gpui::test]
fn sftp_dual_panes_fit_the_dialog_at_multiple_window_sizes(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("test workspace directory");
    let settings = AppSettings {
        default_profile: "muxt-missing-test-shell".into(),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    workspace.update(cx, |workspace, cx| {
        let mut browser =
            SftpBrowserState::new("test".into(), "Test SFTP".into(), directory.path().into())
                .expect("browser");
        browser.home_resolved = true;
        browser.remote_path = RemotePath::parse("/home/test").expect("home");
        browser.entries = (0..60)
            .map(|index| sftp::SftpEntry {
                name: format!("{index}-{}", "long-filename".repeat(20)),
                permissions: "0644".into(),
                size: 1024,
                modified: "1754642761".into(),
                directory: false,
                symlink: false,
            })
            .collect();
        browser.local_entries = browser.entries.clone();
        workspace.sftp_browser = Some(browser);
        workspace.sync_sftp_explorer(sftp_explorer::Side::Local, cx);
        workspace.sync_sftp_explorer(sftp_explorer::Side::Remote, cx);
        workspace.info_dialog = Some(InfoDialog::SftpBrowser);
        cx.notify();
    });
    for (width, height) in [(1440.0, 900.0), (1024.0, 768.0), (800.0, 600.0)] {
        cx.simulate_resize(size(px(width), px(height)));
        let card = cx.debug_bounds("sftp-browser-card").expect("SFTP dialog");
        let remote = cx.debug_bounds("sftp-remote-list").expect("remote list");
        let local = cx.debug_bounds("sftp-local-list").expect("local list");
        assert!(card.left() >= px(0.0) && card.right() <= px(width));
        assert!(card.top() >= px(0.0) && card.bottom() <= px(height));
        assert!(local.left() >= card.left() && remote.right() <= card.right());
        assert!(local.right() < remote.left());
        assert_eq!(remote.size.width, local.size.width);
        assert!(remote.size.height > px(100.0) && local.size.height > px(100.0));
        assert!(remote.bottom() <= card.bottom() && local.bottom() <= card.bottom());
        for selector in [
            "guic-button-remote-go",
            "guic-button-remote-transfer",
            "guic-button-local-go",
            "guic-button-local-transfer",
        ] {
            let control = cx.debug_bounds(selector).expect("pane control");
            assert!(
                control.right() <= card.right(),
                "{selector} overflows at {width}: {control:?}, {card:?}"
            );
        }
    }
    workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
}

#[gpui::test]
fn settings_and_information_dialogs_build_accessibility_trees(cx: &mut TestAppContext) {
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
    workspace.update(cx, |this, _| {
        this.ssh_profiles = ["first", "second"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id, "label": "Production application server",
                    "user": "operator", "host": "application-server-01.internal.example.com"
                }))
                .expect("profile")
            })
            .collect();
        this.settings.ssh_profiles = this.ssh_profiles.clone();
    });
    cx.update(|window, _| window.enable_a11y_for_testing());
    for dialog in [
        InfoDialog::Settings,
        InfoDialog::About,
        InfoDialog::Diagnostics,
        InfoDialog::KeyboardShortcuts,
    ] {
        workspace.update(cx, |this, cx| {
            this.info_dialog = Some(dialog);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, _| {
            assert!(window.debug_a11y_tree_json().is_some());
        });
    }
    workspace.update(cx, |this, cx| {
        this.info_dialog = Some(InfoDialog::Settings);
        this.settings_query = "profiles".into();
        cx.notify();
    });
    cx.simulate_resize(size(px(1100.), px(800.)));
    let options = cx
        .debug_bounds("guic-button-profile-options-first")
        .expect("profile options");
    cx.simulate_click(options.center(), Modifiers::none());
    let mut previous_width = px(0.);
    for (width, height) in [
        (360.0, 640.0),
        (480.0, 360.0),
        (800.0, 600.0),
        (1440.0, 900.0),
    ] {
        cx.simulate_resize(size(px(width), px(height)));
        let card = cx.debug_bounds("settings-card").expect("settings card");
        assert!(card.size.width > previous_width);
        previous_width = card.size.width;
        assert_eq!(
            cx.debug_bounds("settings-nav-General").is_some(),
            width >= 800.
        );
        let footer = cx
            .debug_bounds("guic-button-settings-export")
            .expect("export button");
        assert!(footer.right() <= card.right() && footer.bottom() <= card.bottom());
        assert!(card.left() >= px(0.0) && card.right() <= px(width));
        assert!(card.top() >= px(0.0) && card.bottom() <= px(height));
        let summary = cx
            .debug_bounds("settings-profile-summary-first")
            .expect("profile summary");
        let edit = cx
            .debug_bounds("guic-button-settings-profile.edit-first-Edit")
            .expect("edit button");
        let delete = cx
            .debug_bounds("guic-button-settings-profile.delete-first-Delete")
            .expect("delete button");
        let next = cx
            .debug_bounds("settings-profile-summary-second")
            .expect("second profile");
        assert!(
            summary.size.width
                >= cx
                    .debug_bounds("settings-results")
                    .expect("settings results")
                    .size
                    .width
                    * 0.8,
            "summary must use the dialog width"
        );
        assert!(summary.bottom() <= edit.top());
        assert!(delete.top() >= edit.top());
        assert!(delete.right() <= card.right() && delete.bottom() <= next.top());
    }
    workspace.update(cx, |this, _| this.terminate_all_sessions());
}

#[gpui::test]
fn context_menus_fit_at_window_edges_and_scroll_in_short_windows(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("fixture");
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(
            AppSettings {
                default_profile: "missing-test-shell".into(),
                ..Default::default()
            },
            None,
            directory.path().join("workspace.json"),
            cx,
        )
    });
    cx.simulate_resize(size(px(900.0), px(740.0)));
    let terminal = cx
        .debug_bounds("terminal-pane-terminal-1")
        .expect("terminal");
    let anchor = terminal.bottom_right() - gpui::point(px(2.0), px(2.0));
    cx.simulate_mouse_down(anchor, MouseButton::Right, Modifiers::none());
    let menu = cx.debug_bounds("menu-scroll").expect("terminal menu");
    assert!(menu.right() <= anchor.x && menu.bottom() <= anchor.y);
    assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
    cx.simulate_resize(size(px(480.0), px(280.0)));
    let menu = cx
        .debug_bounds("menu-scroll")
        .expect("resized terminal menu");
    assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
    assert!(menu.right() <= px(480.0) && menu.bottom() <= px(280.0));
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-1000.0))),
        ..Default::default()
    });
    let last = cx
        .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-15")
        .expect("last row");
    assert!(menu.contains(&last.center()));
    let split = cx
        .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-13")
        .expect("split down");
    cx.simulate_click(split.center(), Modifiers::none());
    workspace.update(cx, |this, _| assert_eq!(this.panes.len(), 2));
    let stack = workspace.update(cx, |this, _| this.active_stack_id.clone());
    let close = cx
        .debug_bounds(&format!("compact-tab-close-{stack}-terminal-2"))
        .expect("lower tab");
    cx.simulate_mouse_down(close.center(), MouseButton::Right, Modifiers::none());
    let menu = cx.debug_bounds("menu-scroll").expect("tab menu");
    assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
    assert!(menu.right() <= px(480.0) && menu.bottom() <= px(280.0));
    let rename = cx
        .debug_bounds(&format!(
            "guic-menu-terminal-tab-context-{stack}-terminal-2-menu-item-1"
        ))
        .expect("rename");
    cx.simulate_click(rename.center(), Modifiers::none());
    workspace.update(cx, |this, _| {
        assert!(this.rename_open);
        this.terminate_all_sessions();
    });
}

#[gpui::test]
fn context_menu_returns_focus_to_the_target_pane(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory =
        std::env::temp_dir().join(format!("muxt-context-focus-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    let settings = AppSettings {
        default_profile: format!("muxt-missing-shell-{}", std::process::id()),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.join("workspace.json"), cx)
    });
    let window = cx.window_handle();
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
        });
    })
    .expect("split should open");
    let terminal = cx
        .debug_bounds("terminal-pane-terminal-1")
        .expect("original pane should remain visible");
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .expect("split should mount");
    cx.run_until_parked();
    cx.simulate_mouse_down(terminal.center(), MouseButton::Right, Modifiers::none());
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .expect("context menu should mount");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, _| {
            assert_eq!(workspace.active_pane_id.as_ref(), "terminal-1");
            assert!(workspace.context_menu_focus.is_focused(window));
        });
    })
    .expect("context menu should receive focus");
    cx.simulate_keystrokes("escape");
    workspace.update(cx, |workspace, _| assert!(workspace.context_menu.is_none()));
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .expect("context menu dismissal should render");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        let workspace = workspace.read(cx);
        assert!(
            workspace
                .active_pane()
                .expect("active pane exists")
                .focus
                .is_focused(window)
        );
    })
    .expect("target pane should receive focus");
    let _ = fs::remove_dir_all(directory);
}
