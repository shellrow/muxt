#![cfg(unix)]

use muxt_terminal::{LocalPtySession, TerminalReaderStatus, TerminalTransport};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

fn collect_output_until_exit(session: &mut LocalPtySession) -> (Vec<u8>, i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    loop {
        // Observe reader completion before draining: process exit alone does not
        // guarantee that the reader has forwarded the final output chunk.
        let reader_status = session.reader_status().clone();
        let chunk = session.drain_output();
        let drained = chunk.is_empty();
        output.extend(chunk);
        assert!(
            !matches!(reader_status, TerminalReaderStatus::Failed(_)),
            "PTY reader failed: {reader_status:?}"
        );
        if let Some(code) = session.try_exit_code()
            && reader_status == TerminalReaderStatus::Closed
            && drained
        {
            return (output, code);
        }
        assert!(Instant::now() < deadline, "PTY output or process timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unix_pty_captures_output_and_exit_status() {
    let mut session = LocalPtySession::spawn_command_with_args(
        "/bin/sh",
        ["-c", "printf 'muxt-pty-ok\\n'; exit 7"],
        80,
        24,
    )
    .expect("Unix PTY command should start");
    let (output, exit_code) = collect_output_until_exit(&mut session);
    assert_eq!(exit_code, 7);
    assert!(String::from_utf8_lossy(&output).contains("muxt-pty-ok"));
    assert_eq!(session.reader_status(), &TerminalReaderStatus::Closed);
}

#[test]
fn unix_pty_task_uses_explicit_arguments_directory_and_environment() {
    let directory = std::env::temp_dir();
    let mut session = LocalPtySession::spawn_task_with_notifier(
        "/bin/sh",
        [
            "-c",
            "printf '%s:%s' \"$MUXT_TASK_VALUE\" \"$1\"",
            "task",
            "argument",
        ],
        Some(directory),
        [("MUXT_TASK_VALUE", "environment")],
        80,
        24,
        || {},
    )
    .expect("explicit task should start");
    let (output, exit_code) = collect_output_until_exit(&mut session);
    assert_eq!(exit_code, 0);
    assert!(String::from_utf8_lossy(&output).contains("environment:argument"));
}

#[test]
fn unix_pty_output_notifier_can_follow_a_live_session_to_a_new_owner() {
    let original_notifications = Arc::new(AtomicUsize::new(0));
    let original_counter = Arc::clone(&original_notifications);
    let mut session = LocalPtySession::spawn_command_with_args_and_notifier(
        "/bin/sh",
        ["-c", "read value; printf 'moved:%s' \"$value\""],
        80,
        24,
        move || {
            original_counter.fetch_add(1, Ordering::Relaxed);
        },
    )
    .expect("interactive Unix PTY command should start");

    let moved_notifications = Arc::new(AtomicUsize::new(0));
    let moved_counter = Arc::clone(&moved_notifications);
    session.set_output_notifier(move || {
        moved_counter.fetch_add(1, Ordering::Relaxed);
    });
    session
        .write(b"owner\n")
        .expect("the moved PTY should remain writable");

    let (output, exit_code) = collect_output_until_exit(&mut session);
    assert_eq!(exit_code, 0);
    assert!(String::from_utf8_lossy(&output).contains("moved:owner"));
    assert!(moved_notifications.load(Ordering::Relaxed) > 0);
    assert_eq!(original_notifications.load(Ordering::Relaxed), 0);
}

#[test]
fn unix_pty_force_close_terminates_an_uncooperative_process() {
    let mut session = LocalPtySession::spawn_command_with_args(
        "/bin/sh",
        [
            "-c",
            "trap '' HUP TERM INT; printf 'ready\\n'; while :; do sleep 1; done",
        ],
        80,
        24,
    )
    .expect("uncooperative Unix command should start");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    while !String::from_utf8_lossy(&output).contains("ready") {
        output.extend(session.drain_output());
        assert!(
            Instant::now() < deadline,
            "child did not install signal handlers"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    session
        .force_close()
        .expect("force close should terminate the PTY child");

    let deadline = Instant::now() + Duration::from_secs(5);
    while session.try_exit_code().is_none() {
        assert!(Instant::now() < deadline, "force-closed PTY did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unix_pty_input_backpressure_never_blocks_the_caller() {
    let mut session =
        LocalPtySession::spawn_command_with_args("/bin/sh", ["-c", "exec sleep 30"], 80, 24)
            .expect("non-reading process should start");
    let payload = vec![b'x'; 1024 * 1024];
    let start = Instant::now();
    let mut backpressure = false;
    for _ in 0..32 {
        if let Err(error) = session.write(&payload) {
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            backpressure = true;
            break;
        }
    }
    assert!(backpressure, "input queue must be bounded");
    assert!(start.elapsed() < Duration::from_secs(2));
    session
        .force_close()
        .expect("blocked writer process should stop");
}

fn wait_for_output(session: &mut LocalPtySession, marker: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    loop {
        output.extend(session.drain_output());
        let text = String::from_utf8_lossy(&output);
        if text.contains(marker) {
            return text.into_owned();
        }
        assert!(Instant::now() < deadline, "missing {marker:?}: {text}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unix_pty_unicode_cwd_resize_restart_and_graceful_close() {
    let fixture = std::env::temp_dir().join(format!("muxt 日本語 {}", std::process::id()));
    std::fs::create_dir_all(&fixture).expect("Unicode directory");
    let fixture = fixture.canonicalize().expect("canonical directory");
    let mut session = LocalPtySession::spawn_task_with_notifier(
        "/bin/sh",
        ["-c", "printf '%s\\n' \"$PWD\" \"$MUXT_UNICODE\"; stty size; printf 'READY\\n'; read value; printf 'received:%s\\n' \"$value\""],
        Some(fixture.clone()),
        [("MUXT_UNICODE", "日本語 😀 e\u{301}")],
        80,
        24,
        || {},
    ).expect("shell starts");
    let initial = wait_for_output(&mut session, "READY");
    assert!(session.child_process_id().is_some());
    assert!(initial.contains(fixture.to_str().expect("UTF-8 fixture")));
    assert!(initial.contains("日本語 😀 e\u{301}"));
    assert!(initial.contains("24 80"));
    session.resize(100, 30).expect("resize");
    session.restart().expect("restart");
    let restarted = wait_for_output(&mut session, "READY");
    assert!(session.child_process_id().is_some());
    assert!(restarted.contains("30 100"));
    assert!(restarted.contains("日本語 😀 e\u{301}"));
    session.write("入力\n".as_bytes()).expect("Unicode input");
    let (output, status) = collect_output_until_exit(&mut session);
    assert_eq!(session.child_process_id(), None);
    assert_eq!(status, 0);
    assert!(String::from_utf8_lossy(&output).contains("received:入力"));
    drop(session);
    std::fs::remove_dir(&fixture).expect("remove fixture");

    let mut shell = LocalPtySession::spawn_command_with_args("/bin/sh", ["-i"], 80, 24)
        .expect("interactive shell");
    shell.write(b"printf 'started\\n'\n").expect("input");
    wait_for_output(&mut shell, "started\r\n");
    shell.request_graceful_close().expect("graceful close");
    assert_eq!(collect_output_until_exit(&mut shell).1, 0);
}

#[test]
fn unix_pty_ctrl_c_interrupts_foreground_job_and_preserves_shell() {
    let mut session = LocalPtySession::spawn_command_with_args("/bin/sh", ["-i"], 80, 24)
        .expect("interactive shell");
    session.write(b"sleep 30\n").expect("foreground job");
    // A queued terminal interrupt must arrive after the job has taken the TTY.
    std::thread::sleep(Duration::from_millis(200));
    session.write(b"\x03").expect("Ctrl+C");
    session
        .write(b"printf 'recovered\\n'\n")
        .expect("shell remains usable");
    wait_for_output(&mut session, "recovered\r\n");
    session.request_graceful_close().expect("close shell");
    assert_eq!(collect_output_until_exit(&mut session).1, 0);
}

#[test]
fn unix_pty_force_close_releases_descendant_output_handles() {
    let mut session = LocalPtySession::spawn_command_with_args(
        "/bin/sh",
        [
            "-c",
            "trap '' HUP TERM INT; sleep 30 & printf 'READY\\n'; wait",
        ],
        80,
        24,
    )
    .expect("shell with descendant");
    wait_for_output(&mut session, "READY");
    session.force_close().expect("force close process group");
    collect_output_until_exit(&mut session);
    assert_eq!(session.reader_status(), &TerminalReaderStatus::Closed);
}

#[test]
fn unix_pty_rejects_missing_working_directory() {
    let missing = std::env::temp_dir().join(format!("muxt-missing-{}", std::process::id()));
    assert!(!missing.exists());
    assert!(LocalPtySession::spawn_command_in_dir("/bin/sh", 80, 24, missing).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn unix_pty_force_close_releases_background_job_groups() {
    let mut session = LocalPtySession::spawn_command_with_args("/bin/sh", ["-im"], 80, 24)
        .expect("job control shell");
    session
        .write(b"(trap '' HUP TERM INT; sleep 30) &\nprintf 'READY\\n'\n")
        .expect("background job");
    wait_for_output(&mut session, "READY\r\n");
    session
        .force_close()
        .expect("close shell and background job");
    collect_output_until_exit(&mut session);
}
