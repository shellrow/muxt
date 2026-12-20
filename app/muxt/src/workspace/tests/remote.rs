use super::*;
use crate::workspace::remote::{classify_remote_output, reconnect_delay_for};
#[cfg(unix)]
use crate::workspace::shell::bounded_discovery_output;
use crate::workspace::shell::{find_executable_in_path, valid_tmux_session_name};

#[test]
fn missing_openssh_tools_are_detected_without_launching_a_process() {
    let directory =
        std::env::temp_dir().join(format!("muxt-missing-openssh-test-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("temporary directory should be created");
    let search_path = env::join_paths([&directory]).expect("test search path should encode");

    assert!(find_executable_in_path("ssh", Some(&search_path)).is_none());
    assert!(find_executable_in_path("sftp", Some(&search_path)).is_none());

    fs::remove_dir_all(directory).expect("temporary directory should be removed");
}

#[cfg(unix)]
#[test]
fn executable_discovery_skips_non_executable_path_entries() {
    use std::os::unix::fs::PermissionsExt as _;
    let blocked = tempfile::tempdir().expect("non-executable directory");
    let available = tempfile::tempdir().expect("executable directory");
    for (directory, mode) in [(blocked.path(), 0o600), (available.path(), 0o700)] {
        let path = directory.join("ssh");
        fs::write(&path, "fixture").expect("fixture file");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("permissions");
    }
    let search_path = env::join_paths([blocked.path(), available.path()]).expect("PATH");
    assert_eq!(
        find_executable_in_path("ssh", Some(&search_path)),
        Some(available.path().join("ssh"))
    );
}

#[cfg(unix)]
#[test]
fn command_discovery_bounds_output_and_waits_for_success() {
    for script in [
        "sleep 5",
        "yes x",
        "printf session; exit 1",
        "exec 1>&-; sleep 5",
    ] {
        let started = Instant::now();
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", script]);
        assert!(bounded_discovery_output(&mut command).is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "printf session"]);
    assert_eq!(
        bounded_discovery_output(&mut command),
        Some(b"session".to_vec())
    );
}

#[test]
fn quick_connect_and_queued_operations_cannot_switch_to_another_host_by_id() {
    let mut original = quick_connect_profile("user@host").expect("profile");
    let mut other = quick_connect_profile("user-host").expect("colliding profile");
    assert_eq!(original.id, other.id);
    assign_unique_profile_id(&mut other, std::slice::from_ref(&original));
    assert_ne!(original.id, other.id);

    let root = tempfile::tempdir().expect("fixture");
    let mut browser = SftpBrowserState::new(
        original.id.clone(),
        original.label.clone(),
        root.path().into(),
    )
    .expect("browser");
    browser.connection_args = original.native_sftp_args();
    assert!(browser.matches_profile(&original));
    original.host = "updated-host".into();
    assert!(!browser.matches_profile(&original));
}

#[test]
fn quick_connect_inherits_ports_only_when_not_explicit() {
    for target in ["test-alias", "user@test-alias", "[::1]"] {
        let profile = quick_connect_profile(target).expect("implicit port");
        assert!(profile.inherit_ssh_port);
        assert!(!profile.command_args().iter().any(|arg| arg == "-p"));
        assert!(!profile.sftp_command_args().iter().any(|arg| arg == "-P"));
    }
    let explicit = quick_connect_profile("test-alias:22").expect("explicit port");
    assert!(!explicit.inherit_ssh_port);
    assert_eq!(explicit.command_args(), ["-p", "22", "--", "test-alias"]);
    assert!(quick_connect_profile("[::1]ignored").is_err());
}

#[test]
fn quick_connect_parser_accepts_hosts_ports_and_ipv6_without_shell_strings() {
    let profile =
        quick_connect_profile("deploy@example.test:2222").expect("destination should be valid");
    assert_eq!(profile.user.as_deref(), Some("deploy"));
    assert_eq!(profile.host, "example.test");
    assert_eq!(profile.port, 2222);
    assert_eq!(
        profile.command_args(),
        ["-p", "2222", "--", "deploy@example.test"]
    );

    let ipv6 =
        quick_connect_profile("user@[2001:db8::1]:2200").expect("IPv6 destination should be valid");
    assert_eq!(ipv6.host, "2001:db8::1");
    assert_eq!(ipv6.port, 2200);
    assert_eq!(
        ipv6.sftp_command_args(),
        ["-P", "2200", "--", "user@[2001:db8::1]"]
    );
    assert_eq!(
        ipv6.native_sftp_args(),
        ["-p", "2200", "--", "user@2001:db8::1"]
    );

    for invalid in [
        "-oProxyCommand=bad",
        "user name@host",
        "host:0",
        "user@@host",
    ] {
        assert!(quick_connect_profile(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn remote_output_classifier_surfaces_trust_authentication_and_disconnect_states() {
    assert!(matches!(
        classify_remote_output("The authenticity of host cannot be established"),
        Some((PaneLifecycle::RequiresAttention(_), _))
    ));
    assert!(matches!(
        classify_remote_output("Permission denied (publickey)."),
        Some((PaneLifecycle::Failed(_), _))
    ));
    assert!(matches!(
        classify_remote_output("Connection reset by peer"),
        Some((PaneLifecycle::Disconnected, _))
    ));
    assert!(classify_remote_output("Welcome to the remote host").is_none());
}

#[test]
fn reconnect_policy_is_bounded_and_respects_exit_status() {
    let mut profile = quick_connect_profile("example.test").expect("profile should parse");
    profile.reconnect_policy = ReconnectPolicy::OnFailure;
    profile.reconnect_delay_ms = 500;
    profile.reconnect_max_attempts = 2;
    let shell = format!("ssh:{}", profile.id);
    assert_eq!(
        reconnect_delay_for(&shell, 1, 0, std::slice::from_ref(&profile)),
        Some(Duration::from_millis(500))
    );
    assert_eq!(
        reconnect_delay_for(&shell, 0, 0, std::slice::from_ref(&profile)),
        None
    );
    assert_eq!(reconnect_delay_for(&shell, 1, 2, &[profile]), None);
}

#[test]
fn tmux_session_names_are_bounded_and_cannot_be_option_injections() {
    assert!(valid_tmux_session_name("project:editor"));
    assert!(valid_tmux_session_name("work_1"));
    assert!(!valid_tmux_session_name("-L"));
    assert!(!valid_tmux_session_name("two words"));
    assert!(!valid_tmux_session_name(""));
    assert!(!valid_tmux_session_name(&"x".repeat(129)));
}

#[gpui::test]
fn file_explorer_stays_local_for_disconnected_ssh_tabs(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let root = tempfile::tempdir().expect("fixture");
    let profile = quick_connect_profile("example.test").expect("profile");
    let settings = AppSettings {
        default_profile: "missing-test-shell".into(),
        ssh_profiles: vec![profile.clone()],
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, root.path().join("workspace.json"), cx)
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let pane = &mut this.panes[0];
            pane.shell = format!("ssh:{}", profile.id).into();
            pane.lifecycle = PaneLifecycle::Disconnected;
            this.execute_command("files.open", window, cx);
            assert_eq!(this.info_dialog, Some(InfoDialog::LocalFiles));
            assert!(this.pending_confirmation.is_none());
            assert!(this.sftp_browser.is_none());
        });
    });
}

#[cfg(unix)]
#[gpui::test]
fn file_explorer_confirms_the_active_ssh_destination(cx: &mut TestAppContext) {
    use crate::workspace::bindings::configured_key_bindings;
    use std::os::unix::fs::PermissionsExt as _;

    // Isolate PATH and settings so neither SSH nor SFTP can contact a real host.
    const FIXTURE: &str = "MUXT_TEST_EXPLORER_SSH_DIR";
    let Some(root) = env::var_os(FIXTURE) else {
        let directory = tempfile::tempdir().expect("fixture");
        let ssh = directory.path().join("ssh");
        fs::write(
            &ssh,
            r#"#!/bin/sh
case " $* " in
  *" -s "*) printf '%s\n' "$@" > "$MUXT_TEST_EXPLORER_SSH_DIR/request"; exit 1 ;;
  *) printf 'ready\n'; read line ;;
esac
"#,
        )
        .expect("fake ssh");
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).expect("executable");
        let result = std::process::Command::new(env::current_exe().expect("test binary"))
            .arg("file_explorer_confirms_the_active_ssh_destination")
            .env(FIXTURE, directory.path())
            .env("MUXT_STATE_DIR", directory.path())
            .env("HOME", directory.path())
            .env("PATH", directory.path())
            .output()
            .expect("isolated test");
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            directory.path().join("request").exists(),
            "the isolated test must run"
        );
        return;
    };
    let root = PathBuf::from(root);
    let request = root.join("request");
    cx.update(guic::init);
    let profile = quick_connect_profile("deploy@example.test:2222").expect("profile");
    let settings = AppSettings {
        default_profile: "missing-test-shell".into(),
        ssh_profiles: vec![profile.clone()],
        ..AppSettings::default()
    };
    cx.update(|cx| cx.bind_keys(configured_key_bindings(&settings)));
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, root.join("workspace.json"), cx)
    });
    let open_ssh = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                // PTY reader threads cannot wake the single-threaded GPUI test scheduler.
                this.output_events.close();
                this.execute_command(&format!("ssh:{}", profile.id), window, cx);
                let pane = this.panes.last_mut().expect("SSH pane");
                assert!(pane.session.is_some());
                let deadline = Instant::now() + Duration::from_secs(5);
                while this.active_pane().expect("SSH pane").lifecycle == PaneLifecycle::Starting {
                    assert!(Instant::now() < deadline, "SSH startup timed out");
                    std::thread::sleep(Duration::from_millis(5));
                    this.refresh_output(cx);
                }
            })
        })
    };
    let click = |cx: &mut gpui::VisualTestContext, selector: &str| {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
    };
    open_ssh(cx);
    click(cx, "guic-button-toolbar-files");
    assert!(cx.debug_bounds("guic-button-Open SFTP").is_some());
    workspace.update(cx, |this, _| {
        assert!(this.info_dialog.is_none());
        assert!(this.sftp_browser.is_none());
    });
    click(cx, "guic-button-Cancel");
    workspace.update(cx, |this, _| assert!(this.pending_confirmation.is_none()));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-shift-e");
    assert!(cx.debug_bounds("guic-button-Open SFTP").is_some());
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    workspace.update(cx, |this, _| {
        assert!(this.pending_confirmation.is_none());
        assert!(this.info_dialog.is_none());
    });
    assert!(!request.exists());
    click(cx, "guic-button-toolbar-files");
    workspace.update(cx, |this, _| {
        this.ssh_profiles[0].host = "changed.test".into()
    });
    click(cx, "guic-button-Open SFTP");
    assert!(!request.exists());
    workspace.update(cx, |this, _| {
        assert!(this.sftp_browser.is_none());
        this.ssh_profiles[0] = profile.clone();
    });

    // A second tab for the same host must not inherit the first tab's confirmation.
    click(cx, "guic-button-toolbar-files");
    open_ssh(cx);
    click(cx, "guic-button-Open SFTP");
    workspace.update(cx, |this, _| assert!(this.sftp_browser.is_none()));
    assert!(!request.exists());

    click(cx, "guic-button-toolbar-files");
    click(cx, "guic-button-Open SFTP");
    cx.run_until_parked();
    let args = fs::read_to_string(request).expect("SFTP request");
    assert!(args.ends_with("-p\n2222\n--\ndeploy@example.test\nsftp\n"));
    assert!(cx.debug_bounds("sftp-browser-card").is_some());
    workspace.update(cx, |this, _| {
        assert!(
            this.sftp_browser
                .as_ref()
                .expect("browser")
                .matches_profile(&profile)
        );
    });
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let generation = this.sftp_browser_generation;
            this.execute_command("files.open", window, cx);
            assert!(this.pending_confirmation.is_none());
            assert_eq!(this.info_dialog, Some(InfoDialog::SftpBrowser));
            assert_eq!(this.sftp_browser_generation, generation);
            this.terminate_all_sessions();
        });
    });
}
