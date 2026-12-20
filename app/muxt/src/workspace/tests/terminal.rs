use super::*;
use crate::workspace::clipboard::{
    paste_preview, paste_requires_confirmation, validated_file_url, validated_http_url,
    validated_mailto_url,
};
use crate::workspace::panes::close_requires_confirmation;
#[cfg(windows)]
use crate::workspace::panes::{reported_terminal_title, terminal_title};
use crate::workspace::render::{accessible_terminal_text, status_is_actionable};
#[cfg(windows)]
use crate::workspace::snapshots::pane_snapshot;

#[cfg(windows)]
#[test]
fn windows_terminal_titles_use_shell_labels_and_preserve_explicit_osc_titles() {
    let profiles = discover_shell_profiles();
    let default = profiles
        .iter()
        .find(|profile| profile.is_default())
        .expect("default shell");
    assert_eq!(&terminal_title("default", None, &profiles), default.label());
    let mut model = TerminalModel::new(80, 24);
    for (id, path, label) in [
        (
            "pwsh",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            "PowerShell",
        ),
        (
            "powershell",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "Windows PowerShell",
        ),
        ("cmd", r"C:\WINDOWS\system32\CMD.EXE", "Command Prompt"),
    ] {
        assert_eq!(terminal_title(id, Some(2), &profiles).as_ref(), label);
        assert_eq!(terminal_title(path, Some(3), &profiles).as_ref(), label);
        model.write(&format!("\x1b]0;{path}\x07"));
        assert_eq!(
            reported_terminal_title(model.title(), &profiles).as_ref(),
            label
        );
    }
    for title in [
        "pwsh.exe",
        "PowerShell 7 - muxt",
        r"Build - C:\src\muxt",
        "Editor",
    ] {
        model.write(&format!("\x1b]2;{title}\x07"));
        assert_eq!(
            reported_terminal_title(model.title(), &profiles).as_ref(),
            title
        );
    }
}

#[cfg(windows)]
#[gpui::test]
fn restored_windows_tabs_only_shorten_automatic_titles(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("workspace fixture");
    let settings = AppSettings {
        default_profile: "muxt-missing-test-shell".into(),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    workspace.update(cx, |workspace, cx| {
        let path = r"C:\Program Files\PowerShell\7\pwsh.exe";
        let mut snapshot = workspace.snapshot();
        snapshot.panes[0].title = path.into();
        workspace
            .restore_snapshot(snapshot.clone(), cx)
            .expect("restore automatic title");
        assert_eq!(workspace.panes[0].title.as_ref(), "PowerShell");

        snapshot.panes[0].custom_title = true;
        workspace
            .restore_snapshot(snapshot, cx)
            .expect("restore renamed tab");
        assert_eq!(workspace.panes[0].title.as_ref(), path);
        workspace
            .closed_tabs
            .push_front(pane_snapshot(&workspace.panes[0]));
        workspace.reopen_closed_tab(cx);
        let reopened = workspace.active_pane().expect("reopened tab");
        assert!(reopened.custom_title);
        assert_eq!(reopened.title.as_ref(), path);
    });
}

#[test]
fn paste_preview_is_bounded_and_exposes_control_characters() {
    let preview = paste_preview("Terminal 1", "echo ok\n\x1b[31m\u{202e}text");
    assert!(preview.contains("Destination: Terminal 1"));
    assert!(preview.contains("\\n"));
    assert!(!preview.contains('\x1b'));
    assert!(!preview.contains('\u{202e}'));
    let long = paste_preview("日本語", &"語".repeat(1000));
    assert!(long.ends_with('…'));
    assert!(long.len() < 1024);
}

#[test]
fn multiline_paste_confirmation_policy_is_explicit() {
    assert!(!paste_requires_confirmation("echo safe", true));
    assert!(paste_requires_confirmation("echo one\necho two", true));
    assert!(paste_requires_confirmation("echo one\recho two", true));
    assert!(!paste_requires_confirmation("echo one\necho two", false));
}

#[test]
fn accessible_terminal_text_preserves_wrapped_lines_and_utf8_boundaries() {
    let mut model = TerminalModel::new(5, 4);
    model.write("hello world\r\n終");
    let text = accessible_terminal_text(&model);

    assert!(text.contains("hello world"));
    assert!(text.contains('終'));
    assert!(text.is_char_boundary(text.len()));
    assert!(text.len() <= 16_384);
}

#[test]
fn close_confirmation_bypasses_only_clean_local_shells_by_default() {
    assert!(!close_requires_confirmation(
        true,
        false,
        false,
        true,
        &PaneLifecycle::Idle
    ));
    assert!(close_requires_confirmation(
        true,
        false,
        false,
        true,
        &PaneLifecycle::Busy
    ));
    assert!(close_requires_confirmation(
        true,
        false,
        true,
        true,
        &PaneLifecycle::Idle
    ));
    assert!(!close_requires_confirmation(
        false,
        true,
        true,
        true,
        &PaneLifecycle::Busy
    ));
}

#[test]
fn status_messages_keep_only_actionable_failures_persistent() {
    assert!(status_is_actionable("Workspace save failed: disk full"));
    assert!(status_is_actionable(
        "Workspace persistence is read-only: lock is held"
    ));
    assert!(status_is_actionable("SSH profile not found: production"));
    assert!(!status_is_actionable("Added default terminal"));
    assert!(!status_is_actionable("Workspace autosaved"));
}

#[test]
fn selected_link_validation_allows_only_bounded_http_urls_without_credentials() {
    assert_eq!(
        validated_http_url(" https://example.com/docs?q=muxt ").as_deref(),
        Some("https://example.com/docs?q=muxt")
    );
    assert_eq!(
        validated_http_url("http://localhost:8080/").as_deref(),
        Some("http://localhost:8080/")
    );
    assert!(validated_http_url("javascript:alert(1)").is_none());
    assert!(validated_http_url("https://user@example.com/private").is_none());
    assert!(validated_http_url("https://example.com:invalid/").is_none());
    assert!(validated_http_url("https://example.com/a b").is_none());
    assert!(validated_http_url(&format!("https://example.com/{}", "x".repeat(2048))).is_none());
    assert_eq!(
        validated_mailto_url("mailto:user@example.com?subject=muxt").as_deref(),
        Some("mailto:user@example.com?subject=muxt")
    );
    assert!(validated_mailto_url("mailto:user@example.com?body=%0aattack").is_none());
    assert!(validated_mailto_url("file:///tmp/example").is_none());
}

#[test]
fn file_link_validation_requires_an_existing_explicit_path() {
    let directory =
        std::env::temp_dir().join(format!("muxt-file-link-test-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("temporary directory is created");
    let file = directory.join("file name.txt");
    fs::write(&file, b"test").expect("test file is written");

    let url = validated_file_url("./file name.txt", Some(&directory))
        .expect("existing file should be accepted");
    assert!(url.starts_with("file://"));
    assert!(url.contains("file%20name.txt"));
    assert!(
        !url.contains("%3F/"),
        "verbatim paths must not leak into URLs: {url}"
    );
    assert_eq!(
        validated_file_url(&url, None).as_deref(),
        Some(url.as_str())
    );
    assert!(validated_file_url("./missing.txt", Some(&directory)).is_none());
    assert!(validated_file_url("javascript:alert(1)", Some(&directory)).is_none());

    fs::remove_dir_all(directory).expect("temporary directory is removed");
}

#[cfg(unix)]
#[gpui::test]
fn workspace_preserves_output_when_process_exits_before_reader(cx: &mut TestAppContext) {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("test workspace directory");
    let settings = AppSettings {
        default_profile: "muxt-missing-test-shell".into(),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let first_notification = AtomicBool::new(true);
    let mut session = LocalPtySession::spawn_command_with_args_and_notifier(
        "/bin/sh",
        [
            "-c",
            "stty -echo; printf 'final-output\\n'; read value; exit 7",
        ],
        80,
        24,
        move || {
            if first_notification.swap(false, Ordering::SeqCst) {
                entered_tx.send(()).expect("notify test of paused reader");
                release_rx
                    .lock()
                    .expect("reader gate")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("test should release the reader");
            }
        },
    )
    .expect("test PTY should start");
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reader should pause after the first output chunk");
    session.write(b"continue\n").expect("let the child exit");
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.try_exit_code().is_none() {
        assert!(
            Instant::now() < deadline,
            "child should exit before reader resumes"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    workspace.update(cx, |workspace, cx| {
        workspace.panes[0].session = Some(session);
        workspace.refresh_output(cx);
        workspace.refresh_output(cx);
        assert!(
            workspace.panes[0].session.is_some(),
            "retain the pending reader"
        );
        assert!(
            !accessible_terminal_text(&workspace.panes[0].model.borrow())
                .contains("process exited with status")
        );
    });
    release_tx.send(()).expect("resume the output reader");
    loop {
        let complete = workspace.update(cx, |workspace, cx| {
            workspace.refresh_output(cx);
            workspace.panes[0].session.is_none()
        });
        if complete {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "workspace should finish draining output"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    workspace.update(cx, |workspace, _| {
        let text = accessible_terminal_text(&workspace.panes[0].model.borrow());
        let output = text.find("final-output").expect("final output is retained");
        let exit = text
            .find("process exited with status 7")
            .expect("exit is reported");
        assert!(output < exit, "final output must precede the exit message");
    });
}

#[gpui::test]
fn terminal_mouse_selection_and_context_copy_survive_repaints(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("test directory");
    let settings = AppSettings {
        default_profile: format!("muxt-missing-shell-{}", std::process::id()),
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    workspace.update(cx, |workspace, cx| {
        let pane = workspace.active_pane().expect("active pane");
        let mut model = pane.model.borrow_mut();
        *model = TerminalModel::new(model.columns(), model.rows());
        model.write("alpha beta gamma");
        cx.notify();
    });
    let terminal = cx
        .debug_bounds("terminal-pane-terminal-1")
        .expect("terminal");
    let metrics = workspace.update(cx, |workspace, cx| {
        workspace
            .active_pane()
            .expect("active pane")
            .input_state
            .read(cx)
            .snapshot()
            .expect("input geometry")
            .metrics
    });
    let cell = |column| {
        metrics
            .bounds_for_position(muxt_terminal::TerminalPosition { row: 0, column })
            .center()
    };
    cx.simulate_mouse_down(cell(0), MouseButton::Left, Modifiers::none());
    // Force a new render between every stage of the gesture.
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.simulate_mouse_move(cell(4), MouseButton::Left, Modifiers::none());
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.simulate_mouse_move(cell(0), MouseButton::Left, Modifiers::none());
    workspace.update(cx, |workspace, _| {
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .selected_text()
                .as_deref(),
            Some("a")
        );
    });
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.simulate_mouse_move(cell(4), MouseButton::Left, Modifiers::none());
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.simulate_mouse_up(cell(4), MouseButton::Left, Modifiers::none());
    workspace.update(cx, |workspace, _| {
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .selected_text()
                .as_deref(),
            Some("alpha")
        );
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: cell(7),
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    let _ = cx.debug_bounds("terminal-pane-terminal-1");
    cx.simulate_event(gpui::MouseUpEvent {
        position: cell(7),
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    workspace.update(cx, |workspace, _| {
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .selected_text()
                .as_deref(),
            Some("beta")
        );
    });
    cx.simulate_mouse_down(cell(7), MouseButton::Right, Modifiers::none());
    let copy = cx
        .debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-0")
        .expect("Copy menu item");
    cx.simulate_mouse_move(copy.center(), None, Modifiers::none());
    cx.simulate_click(copy.center(), Modifiers::none());
    workspace.update(cx, |workspace, cx| {
        assert!(workspace.context_menu.is_none());
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("beta")
        );
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .selected_text()
                .as_deref(),
            Some("beta")
        );
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .clipboard_paste_bytes(cx),
            Some(b"beta".to_vec())
        );
    });
    cx.simulate_mouse_down(cell(7), MouseButton::Right, Modifiers::none());
    let _ = cx.debug_bounds("guic-menu-terminal-context-terminal-1-menu-item-0");
    cx.simulate_click(
        gpui::point(terminal.left() + px(20.0), terminal.bottom() - px(20.0)),
        Modifiers::none(),
    );
    workspace.update(cx, |workspace, _| {
        assert!(workspace.context_menu.is_none());
        assert_eq!(
            workspace
                .active_pane()
                .expect("pane")
                .model
                .borrow()
                .selected_text()
                .as_deref(),
            Some("beta")
        );
    });
}
