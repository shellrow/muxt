use super::*;

#[gpui::test]
fn palette_traps_focus_and_outside_presses_dismiss_without_click_through(cx: &mut TestAppContext) {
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
    cx.simulate_resize(size(px(1000.0), px(800.0)));
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
    let input = cx
        .debug_bounds("guic-text-input-muxt-command-palette-search")
        .expect("palette input");
    cx.simulate_click(input.center(), Modifiers::none());
    for key in ["tab", "shift-tab", "tab"] {
        cx.simulate_keystrokes(key);
        cx.update(|window, cx| {
            assert!(
                workspace
                    .read(cx)
                    .command_palette
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
            );
        });
    }
    workspace.update(cx, |this, _| {
        let model = this.active_pane().expect("pane").model.clone();
        for _ in 0..200 {
            model.borrow_mut().write("palette scroll isolation\r\n");
        }
        assert_eq!(model.borrow().viewport_offset(), 0);
    });
    for position in [gpui::point(px(20.0), px(750.0)), input.center()] {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 10.0)),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        workspace.update(cx, |this, _| {
            assert!(this.palette_open);
            assert_eq!(
                this.active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .viewport_offset(),
                0,
                "palette scroll events must not scroll the terminal"
            );
        });
    }
    // Reproduce refocusing after an external/programmatic focus change.
    cx.update(|window, cx| {
        workspace
            .read(cx)
            .active_pane()
            .expect("pane")
            .focus
            .clone()
            .focus(window, cx);
    });
    cx.simulate_click(input.center(), Modifiers::none());
    cx.update(|window, cx| {
        assert!(
            workspace
                .read(cx)
                .command_palette
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
        assert!(workspace.read(cx).palette_open);
    });
    cx.simulate_input("Split Right");
    cx.simulate_keystrokes("enter");
    workspace.update(cx, |this, _| {
        assert!(!this.palette_open);
        assert_eq!(
            this.panes.len(),
            2,
            "typing and Enter must activate the palette"
        );
    });
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
        cx.simulate_mouse_down(gpui::point(px(20.0), px(750.0)), button, Modifiers::none());
        workspace.update(cx, |this, _| {
            assert!(!this.palette_open);
            assert!(this.context_menu.is_none());
            assert!(
                this.active_pane()
                    .expect("pane")
                    .model
                    .borrow()
                    .selection()
                    .is_none()
            );
        });
        cx.simulate_mouse_up(gpui::point(px(20.0), px(750.0)), button, Modifiers::none());
    }
    let toolbar = cx
        .debug_bounds("guic-button-toolbar-new-terminal")
        .expect("toolbar button");
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
    cx.simulate_click(toolbar.center(), Modifiers::none());
    workspace.update(cx, |this, _| {
        assert!(!this.palette_open);
        assert_eq!(this.panes.len(), 2);
        assert!(
            this.toolbar_menu.is_none(),
            "dismissal must not activate the toolbar beneath it"
        );
        this.terminate_all_sessions();
    });
}

#[gpui::test]
fn opening_palette_cancels_deferred_terminal_focus(cx: &mut TestAppContext) {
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
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.search_open = true;
            this.search_input
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            assert!(this.dismiss_topmost_transient(window, cx));
            assert!(
                this.active_pane().expect("pane").focus.is_focused(window),
                "dismissal must restore shortcut routing before the next frame"
            );
            this.show_palette(window, cx);
            assert!(
                this.command_palette
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
            );
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        workspace.update(cx, |this, cx| {
            assert!(
                this.command_palette
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
            );
            this.terminate_all_sessions();
        })
    });
}

#[gpui::test]
fn search_navigation_stays_in_the_field_and_preserves_terminal_space(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("workspace");
    let settings = AppSettings {
        default_profile: "missing-test-shell".into(),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.status = SharedString::default();
            this.active_pane()
                .expect("pane")
                .model
                .borrow_mut()
                .write("qa-error qa-error qa-error");
            this.show_search(window, cx);
        });
    });
    cx.update(|window, cx| window.simulate_next_frame(cx));
    let area = cx.debug_bounds("workspace-terminal-area").expect("area");
    cx.simulate_input("qa-error");
    cx.simulate_keystrokes("shift-enter");
    cx.run_until_parked();
    workspace.update(cx, |this, _| {
        assert_eq!(this.search_index, 2);
        assert!(this.status.is_empty());
    });
    assert_eq!(cx.debug_bounds("workspace-terminal-area"), Some(area));
    cx.simulate_keystrokes("enter");
    workspace.update(cx, |this, _| assert_eq!(this.search_index, 0));
    let next = cx
        .debug_bounds("guic-button-terminal-search-next")
        .expect("next");
    cx.simulate_click(next.center(), Modifiers::none());
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.simulate_input("s");
    workspace.update(cx, |this, _| {
        assert_eq!(this.search_query, "qa-errors");
    });
    let selection = workspace.update(cx, |this, cx| {
        let model = this.active_pane().expect("pane").model.clone();
        model.borrow_mut().select_all();
        this.search_options.selection_only = true;
        this.update_search_query("qa-error", cx);
        this.move_search(1, cx);
        model.borrow().selection()
    });
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert_eq!(this.search_matches.len(), 3);
        this.move_search(1, cx);
        assert_eq!(
            this.active_pane().expect("pane").model.borrow().selection(),
            selection
        );
        this.search_options.selection_only = false;
    });
    cx.simulate_resize(size(px(320.), px(240.)));
    workspace.update(cx, |this, cx| {
        this.search_options.regex = true;
        this.update_search_query(&format!("({}", "long".repeat(128)), cx);
        this.refresh_search_matches(cx);
    });
    cx.run_until_parked();
    let surface = cx.debug_bounds("terminal-search-surface").expect("search");
    let result = cx
        .debug_bounds("terminal-search-result-count")
        .expect("invalid pattern");
    assert!(
        surface.left() >= px(0.) && surface.right() <= px(320.) && surface.bottom() <= px(240.),
        "{surface:?}"
    );
    assert!(surface.contains(&result.origin) && surface.contains(&result.bottom_right()));
    workspace.update(cx, |this, _| assert!(this.search_error.is_some()));
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        let this = workspace.read(cx);
        assert!(!this.search_open);
        assert!(this.active_pane().expect("pane").focus.is_focused(window));
    });
}

#[gpui::test]
fn pending_search_navigation_reveals_results_and_discards_old_queries(cx: &mut TestAppContext) {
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
    workspace.update(cx, |this, cx| {
        this.search_open = true;
        let model = this.active_pane().expect("pane").model.clone();
        model
            .borrow_mut()
            .write("needle first\r\nneedle second\r\nneedle third\r\n");
        for _ in 0..100 {
            model.borrow_mut().write("filler\r\n");
        }
        this.update_search_query("needle", cx);
        this.move_search(1, cx);
        assert!(this.search_pending);
        assert!(!this.status.contains("No terminal search matches"));
    });
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert!(!this.search_pending);
        assert_eq!(this.search_matches.len(), 3);
        assert_eq!(this.search_index, 0);
        assert!(
            this.active_pane()
                .expect("pane")
                .model
                .borrow()
                .viewport_offset()
                > 0
        );
        this.update_search_query("needle", cx);
        this.move_search(-1, cx);
    });
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert_eq!(this.search_index, 2);
        this.update_search_query("needle", cx);
        this.move_search(1, cx);
        this.move_search(1, cx);
    });
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert_eq!(this.search_index, 1);
        this.update_search_query("needle", cx);
        this.move_search(1, cx);
        this.move_search(-1, cx);
    });
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        assert_eq!(this.search_index, 2);
        this.update_search_query("needle", cx);
        this.move_search(-1, cx);
        this.update_search_query("absent", cx);
        this.refresh_search_matches(cx);
    });
    cx.run_until_parked();
    workspace.update(cx, |this, _| {
        assert!(this.search_matches.is_empty());
        assert_eq!(this.search_navigation, None);
        assert!(!this.search_pending);
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.update_search_query("needle", cx);
            this.move_search(-1, cx);
            let old_worker = this.search_cancel.clone();
            this.add_terminal("missing-test-shell", window, cx);
            this.active_pane()
                .expect("new pane")
                .model
                .borrow_mut()
                .write("needle new pane");
            this.move_search(1, cx);
            assert!(old_worker.load(Ordering::Acquire));
        });
    });
    cx.run_until_parked();
    workspace.update(cx, |this, _| {
        assert_eq!(this.search_matches.len(), 1);
        assert_eq!(this.search_index, 0);
        assert_eq!(this.search_cache.pane_id, this.active_pane_id);
        assert!(!this.search_pending);
        this.terminate_all_sessions();
    });
}

#[gpui::test]
fn changing_search_query_invalidates_results_errors_and_workers(cx: &mut TestAppContext) {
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
    workspace.update(cx, |this, cx| {
        this.search_matches.push(TerminalSearchMatch {
            row: 0,
            start_column: 0,
            end_column: 3,
        });
        this.search_error = Some("Invalid pattern".into());
        let cancelled = this.search_cancel.clone();
        this.update_search_query("new query", cx);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(this.search_matches.is_empty());
        assert!(this.search_error.is_none());
        assert!(this.search_deadline.is_some());
        this.search_error = Some("Invalid pattern".into());
        this.update_search_query("", cx);
        assert!(this.search_error.is_none());
        assert!(this.search_deadline.is_none());
        this.terminate_all_sessions();
    });
}
