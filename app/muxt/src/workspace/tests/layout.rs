use super::*;
use crate::workspace::layout::{
    balance_layout_splits, directional_stack_neighbor, find_stack_tab_indices,
    nearest_split_for_stack, normalize_legacy_split_ratios, other_unpinned_tab_selections,
    resize_layout_at_path, unpinned_tab_selections_right,
};
use crate::workspace::preferences::configured_theme;

#[test]
fn compact_split_resize_supports_nearly_full_range() {
    let mut layout = DockLayout::new(DockNode::horizontal(
        DockNode::Tabs(DockTabs::new(
            "left",
            vec![DockTab::new("left-tab", "Left", "default")],
        )),
        DockNode::Tabs(DockTabs::new(
            "right",
            vec![DockTab::new("right-tab", "Right", "default")],
        )),
        500,
    ));

    assert!(resize_layout_at_path(&mut layout, &[], 20));
    let DockNode::Split { ratio, .. } = layout.root() else {
        panic!("layout should remain split");
    };
    assert_eq!(*ratio, 20);
}

#[test]
fn legacy_default_split_ratio_is_normalized_to_equal() {
    let layout = DockLayout::new(DockNode::horizontal(
        DockNode::Tabs(DockTabs::new(
            "left",
            vec![DockTab::new("left-tab", "Left", "default")],
        )),
        DockNode::Tabs(DockTabs::new(
            "right",
            vec![DockTab::new("right-tab", "Right", "default")],
        )),
        680,
    ));

    let mut legacy = serde_json::to_value(&layout).expect("serialize current layout");
    assert_eq!(
        normalize_legacy_split_ratios(layout.clone()).root(),
        layout.root()
    );
    legacy["root"]["Split"]
        .as_object_mut()
        .expect("split object")
        .remove("id");
    let layout = normalize_legacy_split_ratios(
        serde_json::from_value(legacy).expect("deserialize legacy layout"),
    );
    let DockNode::Split { ratio, .. } = layout.root() else {
        panic!("layout should remain split");
    };
    assert_eq!(*ratio, 500);
}

#[test]
fn bulk_tab_close_candidates_preserve_active_and_pinned_tabs() {
    let tabs = DockTabs::new(
        "main",
        vec![
            DockTab::new("left", "Left", "default"),
            DockTab::new("active", "Active", "default"),
            DockTab::new("pinned", "Pinned", "default").pinned(true),
            DockTab::new("right", "Right", "default"),
        ],
    );

    let others = other_unpinned_tab_selections(&tabs, "active")
        .into_iter()
        .map(|selection| selection.tab_id().to_string())
        .collect::<Vec<_>>();
    assert_eq!(others, ["left", "right"]);

    let right = unpinned_tab_selections_right(&tabs, "active")
        .into_iter()
        .map(|selection| selection.tab_id().to_string())
        .collect::<Vec<_>>();
    assert_eq!(right, ["right"]);
}

#[test]
fn keyboard_resize_targets_the_nearest_split_on_the_requested_axis() {
    let layout = DockLayout::new(DockNode::horizontal(
        DockNode::Tabs(DockTabs::new(
            "left",
            vec![DockTab::new("left-tab", "Left", "default")],
        )),
        DockNode::vertical(
            DockNode::Tabs(DockTabs::new(
                "top",
                vec![DockTab::new("top-tab", "Top", "default")],
            )),
            DockNode::Tabs(DockTabs::new(
                "bottom",
                vec![DockTab::new("bottom-tab", "Bottom", "default")],
            )),
            650,
        ),
        400,
    ));

    assert_eq!(
        nearest_split_for_stack(layout.root(), "bottom", DockAxis::Vertical, Vec::new()),
        Some((vec![true], 650))
    );
    assert_eq!(
        nearest_split_for_stack(layout.root(), "bottom", DockAxis::Horizontal, Vec::new()),
        Some((Vec::new(), 400))
    );
    assert_eq!(
        directional_stack_neighbor(layout.root(), "bottom", DockAxis::Vertical, false).as_deref(),
        Some("top")
    );
    assert_eq!(
        directional_stack_neighbor(layout.root(), "bottom", DockAxis::Horizontal, false).as_deref(),
        Some("left")
    );
    assert_eq!(
        directional_stack_neighbor(layout.root(), "left", DockAxis::Horizontal, true).as_deref(),
        Some("top")
    );
    assert!(
        directional_stack_neighbor(layout.root(), "left", DockAxis::Horizontal, false).is_none()
    );
}

#[test]
fn balancing_panes_resets_every_nested_split() {
    let mut layout = DockLayout::new(DockNode::horizontal(
        DockNode::Tabs(DockTabs::new(
            "left",
            vec![DockTab::new("left-tab", "Left", "default")],
        )),
        DockNode::vertical(
            DockNode::Tabs(DockTabs::new(
                "top",
                vec![DockTab::new("top-tab", "Top", "default")],
            )),
            DockNode::Tabs(DockTabs::new(
                "bottom",
                vec![DockTab::new("bottom-tab", "Bottom", "default")],
            )),
            720,
        ),
        300,
    ));

    assert!(balance_layout_splits(&mut layout));
    let DockNode::Split { ratio, second, .. } = layout.root() else {
        panic!("root should remain split");
    };
    assert_eq!(*ratio, 500);
    let DockNode::Split { ratio, .. } = second.as_ref() else {
        panic!("nested node should remain split");
    };
    assert_eq!(*ratio, 500);
    assert!(!balance_layout_splits(&mut layout));
}

#[test]
fn navigator_tab_index_lookup_supports_keyboard_equivalent_reordering() {
    let layout = DockLayout::new(DockNode::Tabs(DockTabs::new(
        "main",
        vec![
            DockTab::new("one", "One", "default"),
            DockTab::new("two", "Two", "default"),
            DockTab::new("three", "Three", "default"),
        ],
    )));
    assert_eq!(
        find_stack_tab_indices(layout.root(), "main", "three", "one"),
        Some((2, 0))
    );
    assert_eq!(
        find_stack_tab_indices(layout.root(), "missing", "three", "one"),
        None
    );
}

#[gpui::test]
fn selected_tab_stays_reachable_after_overflow_and_resize(cx: &mut TestAppContext) {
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
            for _ in 0..7 {
                this.add_terminal("missing-test-shell", window, cx);
            }
            this.panes.last_mut().expect("last tab").title = "Long title ".repeat(40).into();
        });
    });
    for width in [800., 360.] {
        cx.simulate_resize(size(px(width), px(360.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        let close = cx
            .debug_bounds("compact-tab-close-main-terminal-8")
            .expect("active close");
        assert!(
            close.left() >= px(0.) && close.right() <= px(width),
            "{close:?}"
        );
    }
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select_tab(&DockTabSelection::new("main", "terminal-1"), window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    let first = cx
        .debug_bounds("compact-tab-close-main-terminal-1")
        .expect("first close");
    assert!(first.left() >= px(0.) && first.right() <= px(360.));
}

#[gpui::test]
fn toolbar_restores_zoom_and_keeps_the_terminal_visible_on_small_screens(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("workspace");
    let settings = AppSettings {
        navigator_width: MAX_NAVIGATOR_WIDTH,
        default_profile: "missing-test-shell".into(),
        ..Default::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    cx.simulate_resize(size(px(1024.), px(600.)));
    let navigator = cx
        .debug_bounds("guic-button-toolbar-navigator")
        .expect("navigator");
    cx.simulate_click(navigator.center(), Modifiers::none());
    let original = cx.debug_bounds("session-navigator").expect("sidebar");
    let collapse = cx
        .debug_bounds("guic-button-navigator-collapse")
        .expect("collapse navigator");
    cx.simulate_click(collapse.center(), Modifiers::none());
    let expand = cx
        .debug_bounds("guic-button-navigator-expand")
        .expect("expand navigator");
    assert_eq!(expand.center().x, navigator.center().x);
    assert_eq!(collapse.center(), expand.center());
    cx.simulate_click(expand.center(), Modifiers::none());
    assert_eq!(cx.debug_bounds("session-navigator"), Some(original));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.navigator_query = "no matching session".into();
            this.execute_command(WorkspaceCommand::TogglePaneZoom.id(), window, cx);
        });
    });
    assert!(cx.debug_bounds("navigator-empty").is_some());
    for width in [800., 600., 480., 320.] {
        cx.simulate_resize(size(px(width), px(300.)));
        let area = cx
            .debug_bounds("workspace-terminal-area")
            .expect("terminal");
        assert!(
            area.size.width >= px(150.) && area.right() <= px(width),
            "{area:?}"
        );
        let mut right = px(0.);
        for id in ["restore", "new-terminal", "split", "find", "more"] {
            let button = cx
                .debug_bounds(&format!("guic-button-toolbar-{id}"))
                .expect("control");
            assert!(
                button.left() >= right && button.right() <= px(width),
                "{id} at {width}: {button:?}"
            );
            right = button.right();
        }
    }
    let restore = cx
        .debug_bounds("guic-button-toolbar-restore")
        .expect("restore");
    cx.simulate_click(restore.center(), Modifiers::none());
    assert!(cx.debug_bounds("guic-button-toolbar-restore").is_none());
    cx.simulate_resize(size(px(1024.), px(600.)));
    assert_eq!(cx.debug_bounds("session-navigator"), Some(original));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.execute_command(WorkspaceCommand::TogglePaneZoom.id(), window, cx);
            this.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
            assert!(!this.pane_zoomed);
            assert_eq!(this.panes.len(), 2);
            this.status = "Settings could not be loaded".into();
            this.autosave_deadline = Some(Instant::now());
            assert!(this.autosave_if_due());
            assert_eq!(this.status, "Settings could not be loaded");
        });
    });
    let dismiss = cx
        .debug_bounds("guic-button-status-dismiss")
        .expect("dismiss");
    cx.simulate_click(dismiss.center(), Modifiers::none());
    workspace.update(cx, |this, _| assert!(this.status.is_empty()));
}

#[gpui::test]
fn compact_layout_contract_holds_at_minimum_and_reference_sizes(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let snapshot = std::env::temp_dir().join(format!(
        "muxt-layout-test-{}-workspace.json",
        std::process::id()
    ));
    let _ = fs::remove_file(&snapshot);
    let settings = AppSettings {
        default_profile: format!("muxt-missing-shell-{}", std::process::id()),
        ..AppSettings::default()
    };
    let (workspace, cx) =
        cx.add_window_view(|_, cx| TerminalWorkspace::new(settings, None, snapshot.clone(), cx));

    for (width, height) in [(1024.0, 640.0), (1280.0, 720.0), (2560.0, 1080.0)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let header = cx
            .debug_bounds("workspace-header")
            .expect("workspace header should render");
        let terminal = cx
            .debug_bounds("workspace-terminal-area")
            .expect("terminal area should render");
        let pane = cx
            .debug_bounds("terminal-pane-terminal-1")
            .expect("terminal pane should render");
        assert_eq!(f32::from(header.size.height), 32.0);
        assert!(f32::from(header.size.width) <= width);
        let content_height = if cfg!(target_os = "windows") {
            let menubar = cx
                .debug_bounds("application-menubar")
                .expect("Windows menu bar");
            assert!(menubar.size.height <= px(40.0));
            assert!(menubar.bottom() <= header.top());
            height - f32::from(menubar.size.height)
        } else {
            height
        };
        assert!(f32::from(terminal.size.height) >= content_height * 0.9);
        assert!(
            f32::from(pane.size.height) >= f32::from(terminal.size.height) - 34.0,
            "terminal pane must receive the available height"
        );
        workspace.update(cx, |workspace, _| {
            assert!(
                workspace.panes[0].model.borrow().rows() > 1,
                "PTY must not collapse to a single row"
            );
        });

        let mut previous_right = 0.0_f32;
        for selector in [
            "guic-button-toolbar-new-terminal",
            "guic-button-toolbar-split",
            "guic-button-toolbar-find",
            "guic-button-toolbar-more",
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} should render"));
            let left = f32::from(bounds.origin.x);
            let right = left + f32::from(bounds.size.width);
            assert!(left >= previous_right);
            assert!(right <= width);
            assert!((28.0..=32.0).contains(&f32::from(bounds.size.height)));
            previous_right = right;
        }
    }

    for theme in [
        ThemePreference::Light,
        ThemePreference::Dark,
        ThemePreference::HighContrastLight,
        ThemePreference::HighContrastDark,
    ] {
        cx.update(|window, cx| {
            cx.set_theme(configured_theme(theme));
            window.refresh();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("workspace-header").is_some());
        assert!(cx.debug_bounds("workspace-terminal-area").is_some());
    }

    let window = cx.window_handle();
    cx.update_window(window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.execute_command(WorkspaceCommand::SplitRight.id(), window, cx);
        });
    })
    .expect("workspace test window should support splitting");
    cx.run_until_parked();
    workspace.update(cx, |workspace, _| {
        assert_eq!(workspace.panes.len(), 2);
        for pane in &workspace.panes {
            assert!(pane.model.borrow().rows() > 1);
        }
    });
    for selector in ["terminal-pane-terminal-1", "terminal-pane-terminal-2"] {
        let pane = cx
            .debug_bounds(selector)
            .expect("each split terminal pane should render");
        assert!(f32::from(pane.size.height) > 100.0);
    }

    workspace.update(cx, |workspace, _| workspace.terminate_all_sessions());
    let _ = fs::remove_file(snapshot);
    let _ = fs::remove_file(std::env::temp_dir().join(format!(
        "muxt-layout-test-{}-workspace.lock",
        std::process::id()
    )));
}
