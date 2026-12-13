#![cfg(target_os = "windows")]

use std::thread;
use std::time::{Duration, Instant};

use muxt_terminal::{
    LocalPtySession, TerminalCloseMode, TerminalModel, TerminalProcessStatus, TerminalTransport,
    default_shell_command, discover_shell_profiles,
};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
// A cold PowerShell start can exceed the I/O timeout on a loaded runner.
// Keep the stricter deadline for interrupt, exit and backpressure checks.
const SHELL_START_TIMEOUT: Duration = Duration::from_secs(45);
const TEST_TIMEOUT: Duration = Duration::from_secs(15);

fn pump_output(session: &mut LocalPtySession, model: &mut TerminalModel, output: &mut Vec<u8>) {
    let chunk = session.drain_output();
    if chunk.is_empty() {
        return;
    }
    output.extend(&chunk);
    model.write_bytes(&chunk);
    let responses = model.take_response_bytes();
    if !responses.is_empty() {
        session
            .write(&responses)
            .expect("terminal query responses should be writable");
    }
}

fn prepare_shell(session: &mut LocalPtySession, model: &mut TerminalModel) {
    // A title OSC can arrive long before PowerShell accepts input. Keep
    // answering terminal queries until the default cmd or PowerShell prompt.
    let deadline = Instant::now() + SHELL_START_TIMEOUT;
    let mut output = Vec::new();
    while Instant::now() < deadline {
        pump_output(session, model, &mut output);
        if model
            .lines()
            .iter()
            .any(|line| line.text().trim_end().ends_with('>'))
        {
            return;
        }
        thread::sleep(POLL_INTERVAL);
    }
    panic!(
        "timed out preparing the ConPTY shell; captured output: {:?}",
        String::from_utf8_lossy(&output)
    );
}

fn wait_for_output(
    session: &mut LocalPtySession,
    model: &mut TerminalModel,
    needle: &str,
) -> String {
    wait_for_output_before(session, model, needle, TEST_TIMEOUT)
}

fn wait_for_output_before(
    session: &mut LocalPtySession,
    model: &mut TerminalModel,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    let mut output = Vec::new();
    while Instant::now() < deadline {
        pump_output(session, model, &mut output);
        let text = String::from_utf8_lossy(&output);
        if text.contains(needle) {
            return text.into_owned();
        }
        if !session.is_running() {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    panic!(
        "timed out waiting for {needle:?}; captured output: {:?}",
        String::from_utf8_lossy(&output)
    );
}

fn wait_for_exit(session: &mut LocalPtySession) -> i32 {
    let deadline = Instant::now() + TEST_TIMEOUT;
    while Instant::now() < deadline {
        if let TerminalProcessStatus::Exited(status) = session.process_status() {
            return status.code;
        }
        thread::sleep(POLL_INTERVAL);
    }
    panic!("timed out waiting for the ConPTY child to exit");
}

fn available_profile(id: &str) -> bool {
    discover_shell_profiles()
        .iter()
        .any(|profile| profile.id().as_ref() == id && profile.is_available())
}

#[test]
fn windows_shell_discovery_selects_an_available_default() {
    let profiles = discover_shell_profiles();
    assert!(
        profiles
            .iter()
            .any(|profile| profile.id().as_ref() == "cmd")
    );
    assert!(
        profiles
            .iter()
            .filter(|profile| profile.is_default())
            .all(|profile| profile.is_available()),
        "an unavailable shell must not be presented as the Windows default"
    );
    assert!(
        profiles
            .iter()
            .any(|profile| profile.is_default() && profile.is_available()),
        "Windows must expose one available default shell"
    );
    assert!(
        profiles
            .iter()
            .any(|profile| profile.command() == default_shell_command())
    );
}

#[test]
fn windows_conpty_cmd_supports_io_cwd_resize_restart_and_shutdown() {
    let directory = std::env::temp_dir().join(format!("muxt conpty 日本語 {}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("Unicode test directory");
    let cwd = directory.canonicalize().expect("canonical cwd");
    let cwd_marker_name = format!("guic-conpty-cwd-marker-{}.tmp", std::process::id());
    let cwd_marker = cwd.join(&cwd_marker_name);
    std::fs::write(&cwd_marker, b"").expect("the cwd marker should be writable");
    let mut session = LocalPtySession::spawn_command_in_dir("cmd.exe", 80, 24, &cwd)
        .expect("cmd.exe should start through Windows ConPTY");
    let mut model = TerminalModel::new(80, 24);
    prepare_shell(&mut session, &mut model);

    session
        .write(b"echo GUIC_^CONPTY_READY\r\n")
        .expect("ConPTY input should be writable");
    wait_for_output(&mut session, &mut model, "GUIC_CONPTY_READY");

    session
        .write(
            format!(
                "if exist \"{cwd_marker_name}\" (echo GUIC_^CWD_MATCH) else (echo GUIC_^CWD_MISMATCH)\r\n"
            )
            .as_bytes(),
        )
        .expect("cmd.exe should accept a cwd check");
    let cwd_output = wait_for_output(&mut session, &mut model, "GUIC_CWD_");
    assert!(
        cwd_output.contains("GUIC_CWD_MATCH"),
        "the ConPTY child did not inherit cwd {}; output: {cwd_output:?}",
        cwd.display()
    );

    session
        .resize(101, 33)
        .expect("Windows ConPTY should accept a resize");
    model.resize(101, 33);
    thread::sleep(Duration::from_millis(100));
    session
        .write(
            b"powershell.exe -NoLogo -NoProfile -Command \"Write-Output ([Console]::WindowWidth.ToString() + 'x' + [Console]::WindowHeight.ToString())\"\r\n",
        )
        .expect("the resized ConPTY should remain writable");
    wait_for_output_before(&mut session, &mut model, "101x33", SHELL_START_TIMEOUT);

    session.restart().expect("a ConPTY session should restart");
    model = TerminalModel::new(101, 33);
    prepare_shell(&mut session, &mut model);
    session
        .write(b"echo GUIC_^CONPTY_RESTARTED\r\n")
        .expect("the restarted ConPTY should accept input");
    wait_for_output(&mut session, &mut model, "GUIC_CONPTY_RESTARTED");

    session
        .close(TerminalCloseMode::Graceful)
        .expect("cmd.exe should accept a graceful exit request");
    assert_eq!(wait_for_exit(&mut session), 0);

    let mut forced = LocalPtySession::spawn_command("cmd.exe", 80, 24)
        .expect("cmd.exe should start for force-close validation");
    forced
        .close(TerminalCloseMode::Force)
        .expect("a ConPTY child should support force close");
    let _ = wait_for_exit(&mut forced);
    std::fs::remove_file(cwd_marker).expect("the cwd marker should be removable");
    std::fs::remove_dir(directory).expect("the test directory should be removable");
}

#[test]
fn windows_conpty_powershell_profiles_execute_when_available() {
    // Match application startup when the test runner is launched through SSH
    // or another console host that disables Ctrl+C for its child processes.
    // SAFETY: no callback pointer is installed; this restores the process flag.
    assert_ne!(
        unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) },
        0,
        "restore normal console Ctrl+C handling"
    );
    for (id, executable) in [("pwsh", "pwsh.exe"), ("powershell", "powershell.exe")] {
        if !available_profile(id) {
            continue;
        }
        let mut session = LocalPtySession::spawn_command(executable, 80, 24)
            .unwrap_or_else(|error| panic!("{executable} should start through ConPTY: {error}"));
        let mut model = TerminalModel::new(80, 24);
        prepare_shell(&mut session, &mut model);
        let prompt_directory = tempfile::tempdir().expect("prompt fixture");
        let prompt_marker = prompt_directory.path().join("ready");
        let prompt_path = prompt_marker.to_string_lossy().replace('\'', "''");
        let marker = format!("GUIC_{}_READY", id.to_ascii_uppercase());
        let marker_suffix = format!("{}_READY", id.to_ascii_uppercase());
        session
            .write(
                format!(
                    "function global:prompt {{ [IO.File]::WriteAllText('{prompt_path}', 'ready'); 'PS QA> ' }}; Write-Output ('GUIC_' + '{marker_suffix}')\r"
                )
                .as_bytes(),
            )
            .unwrap_or_else(|error| panic!("{executable} input should be writable: {error}"));
        wait_for_output(&mut session, &mut model, &marker);
        session
            .write(b"Write-Output ('MUXT_' + 'SLEEPING'); Start-Sleep -Seconds 60\r")
            .expect("start an interruptible foreground command");
        wait_for_output(&mut session, &mut model, "MUXT_SLEEPING");
        std::fs::remove_file(&prompt_marker).expect("previous prompt completed");
        session.write(b"\x03").expect("send Ctrl+C");
        // Drain terminal queries while waiting for the shell to accept input again.
        // ConPTY can reuse already painted prompt cells, so raw output need not
        // contain another literal prompt. Observe the prompt function instead.
        let deadline = Instant::now() + TEST_TIMEOUT;
        let mut interrupted_output = Vec::new();
        while !prompt_marker.exists() {
            pump_output(&mut session, &mut model, &mut interrupted_output);
            assert!(
                Instant::now() < deadline,
                "{executable} did not return to its prompt after Ctrl+C: {:?}",
                String::from_utf8_lossy(&interrupted_output)
            );
            thread::sleep(POLL_INTERVAL);
        }
        session
            .write(b"Write-Output ('MUXT_' + 'INTERRUPTED')\r")
            .expect("shell remains usable");
        wait_for_output(&mut session, &mut model, "MUXT_INTERRUPTED");
        session
            .close(TerminalCloseMode::Graceful)
            .unwrap_or_else(|error| panic!("{executable} should accept `exit`: {error}"));
        assert_eq!(wait_for_exit(&mut session), 0);
    }
}

#[test]
fn windows_conpty_rejects_a_missing_working_directory() {
    let missing = std::env::temp_dir().join(format!(
        "guic-terminal-path-that-must-not-exist-{}",
        std::process::id()
    ));
    assert!(!missing.exists());
    let error = LocalPtySession::spawn_command_in_dir("cmd.exe", 80, 24, &missing)
        .err()
        .expect("a missing working directory must be rejected");
    assert!(error.to_string().contains("does not exist"));
}

#[test]
fn windows_conpty_task_preserves_arguments_environment_and_exit_status() {
    let mut session = LocalPtySession::spawn_task_with_notifier(
        "powershell.exe",
        [
            "-NoLogo",
            "-NoProfile",
            "-Command",
            "Write-Output ($env:MUXT_TEST_VALUE + ':argument with spaces'); exit 7",
        ],
        None,
        [("MUXT_TEST_VALUE", "environment 日本語")],
        100,
        24,
        || {},
    )
    .expect("PowerShell task should start");
    let mut model = TerminalModel::new(100, 24);
    wait_for_output(
        &mut session,
        &mut model,
        "environment 日本語:argument with spaces",
    );
    assert_eq!(wait_for_exit(&mut session), 7);
}

#[test]
fn windows_powershell_command_exits_without_an_explicit_exit_statement() {
    let mut session = LocalPtySession::spawn_command_with_args(
        "powershell.exe",
        [
            "-NoLogo",
            "-NoProfile",
            "-Command",
            "Write-Output ('MUXT_' + 'TASK_DONE')",
        ],
        100,
        24,
    )
    .expect("PowerShell task should start");
    let mut model = TerminalModel::new(100, 24);
    wait_for_output_before(
        &mut session,
        &mut model,
        "MUXT_TASK_DONE",
        SHELL_START_TIMEOUT,
    );
    assert_eq!(wait_for_exit(&mut session), 0);
}

#[test]
fn windows_conpty_drop_does_not_block_when_output_queue_is_full() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    let notifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&notifications);
    let mut session =
        LocalPtySession::spawn_command_with_notifier("powershell.exe", 100, 24, move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })
        .expect("output producer should start");
    let mut model = TerminalModel::new(100, 24);
    prepare_shell(&mut session, &mut model);
    notifications.store(0, Ordering::Relaxed);
    session
        .write(b"while ($true) { [Console]::WriteLine([Guid]::NewGuid().ToString()) }\r\n")
        .expect("start output producer");
    let deadline = Instant::now() + TEST_TIMEOUT;
    while notifications.load(Ordering::Relaxed) < 128 {
        assert!(
            Instant::now() < deadline,
            "producer did not fill the output queue"
        );
        thread::sleep(POLL_INTERVAL);
    }
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        drop(session);
        let _ = sender.send(());
    });
    receiver
        .recv_timeout(TEST_TIMEOUT)
        .expect("dropping a backpressured ConPTY must not deadlock");
}
