//! Local and remote process launch, executable lookup, and tmux discovery.
use super::PaneServices;
use crate::settings::{PortForwardDirection, SshProfile};
use muxt_terminal::{LocalPtySession, TerminalShellProfile};
use std::{
    env,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// Query the shell only when the explorer needs its directory. A shell can
/// change directories without emitting OSC 7.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn live_shell_directory(session: &LocalPtySession) -> Option<PathBuf> {
    let pid = session.child_process_id()?;
    let path = process_directory(pid)?;
    // Discard the result if the child was reaped during the lookup.
    (path.is_absolute() && session.child_process_id() == Some(pid)).then_some(path)
}

#[cfg(target_os = "linux")]
fn process_directory(pid: libc::pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn process_directory(pid: libc::pid_t) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;

    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = i32::try_from(size_of::<libc::proc_vnodepathinfo>()).ok()?;
    // SAFETY: The buffer is aligned for this flavor, writable for exactly
    // `size` bytes, and remains alive for the synchronous call.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: The full record was returned and all fields are integer data.
    let info = unsafe { info.assume_init() };
    let bytes = info.pvi_cdir.vip_path.as_flattened();
    let end = bytes.iter().position(|&byte| byte == 0)?;
    let path = std::ffi::OsString::from_vec(bytes[..end].iter().map(|&byte| byte as u8).collect());
    Some(path.into())
}

pub(super) fn spawn_shell(
    shell: &str,
    columns: usize,
    rows: usize,
    working_directory: Option<&PathBuf>,
    services: PaneServices<'_>,
) -> anyhow::Result<(LocalPtySession, Option<Arc<SshProfile>>)> {
    let notify = pty_notifier(services.output_events);
    let mut ssh_launch = None;
    let session = if let Some(profile_id) = shell.strip_prefix("ssh:") {
        let profile = services
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("SSH profile `{profile_id}` no longer exists"))?;
        ensure_local_forward_ports_available(profile)?;
        let program = find_executable("ssh")
            .ok_or_else(|| anyhow::anyhow!("OpenSSH `ssh` was not found on PATH"))?;
        ssh_launch = Some(Arc::new(profile.clone()));
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            profile.command_args(),
            columns,
            rows,
            notify,
        )
    } else if let Some(profile_id) = shell.strip_prefix("sftp:") {
        let profile = services
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("SSH profile `{profile_id}` no longer exists"))?;
        let program = find_executable("sftp")
            .ok_or_else(|| anyhow::anyhow!("OpenSSH `sftp` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            profile.sftp_command_args(),
            columns,
            rows,
            notify,
        )
    } else if let Some(session_name) = shell.strip_prefix("tmux:") {
        anyhow::ensure!(
            valid_tmux_session_name(session_name),
            "invalid tmux session name"
        );
        let program = find_executable("tmux")
            .ok_or_else(|| anyhow::anyhow!("`tmux` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            ["attach-session", "-t", session_name],
            columns,
            rows,
            notify,
        )
    } else if let Some(profile_id) = shell.strip_prefix("task:") {
        let profile = services
            .task_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| anyhow::anyhow!("task profile `{profile_id}` no longer exists"))?;
        let cwd = profile
            .working_directory
            .clone()
            .or_else(|| working_directory.cloned());
        LocalPtySession::spawn_task_with_notifier(
            profile.executable.clone(),
            profile.arguments.clone(),
            cwd,
            profile.environment.clone(),
            columns,
            rows,
            notify,
        )
    } else if shell == "default" {
        let profile = services
            .shell_profiles
            .iter()
            .find(|profile| profile.is_default())
            .ok_or_else(|| anyhow::anyhow!("default shell profile is unavailable"))?;
        spawn_configured_shell(profile, columns, rows, working_directory, services, notify)
    } else if let Some(profile) = services
        .shell_profiles
        .iter()
        .find(|profile| profile.id().as_ref() == shell)
    {
        spawn_configured_shell(profile, columns, rows, working_directory, services, notify)
    } else if let Some(session_name) = shell.strip_prefix("tmux-new:") {
        anyhow::ensure!(
            valid_tmux_session_name(session_name),
            "invalid tmux session name"
        );
        let program = find_executable("tmux")
            .ok_or_else(|| anyhow::anyhow!("`tmux` was not found on PATH"))?;
        LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            ["new-session", "-s", session_name],
            columns,
            rows,
            notify,
        )
    } else {
        // Custom commands are treated as executable paths, never shell strings.
        if let Some(working_directory) = working_directory {
            LocalPtySession::spawn_command_in_dir_with_notifier(
                shell,
                columns,
                rows,
                working_directory,
                notify,
            )
        } else {
            LocalPtySession::spawn_command_with_notifier(shell, columns, rows, notify)
        }
    }?;
    Ok((session, ssh_launch))
}

pub(super) fn ensure_local_forward_ports_available(profile: &SshProfile) -> anyhow::Result<()> {
    for forward in &profile.port_forwards {
        if forward.direction != PortForwardDirection::Local {
            continue;
        }
        let listener = std::net::TcpListener::bind((forward.bind_host.as_str(), forward.bind_port))
            .map_err(|error| {
                anyhow::anyhow!(
                    "local forward {}:{} is unavailable: {error}",
                    forward.bind_host,
                    forward.bind_port
                )
            })?;
        drop(listener);
    }
    Ok(())
}

fn spawn_configured_shell(
    profile: &TerminalShellProfile,
    columns: usize,
    rows: usize,
    working_directory: Option<&PathBuf>,
    services: PaneServices<'_>,
    notify: impl Fn() + Send + Sync + 'static,
) -> anyhow::Result<LocalPtySession> {
    anyhow::ensure!(
        profile.is_available(),
        "{}",
        profile
            .unavailable_message()
            .unwrap_or_else(|| "Shell profile is unavailable".to_string())
    );
    let mut arguments = services.shell_arguments.to_vec();
    if cfg!(unix) && services.login_shell && !arguments.iter().any(|argument| argument == "-l") {
        arguments.insert(0, "-l".to_string());
    }
    LocalPtySession::spawn_task_with_notifier(
        profile.command().to_path_buf(),
        arguments,
        working_directory.cloned(),
        services.shell_environment.clone(),
        columns,
        rows,
        notify,
    )
}

pub(super) fn pty_notifier(
    output_events: &async_channel::Sender<()>,
) -> impl Fn() + Send + Sync + 'static {
    let output_events = output_events.clone();
    move || {
        let _ = output_events.try_send(());
    }
}

pub(super) fn find_executable(name: &str) -> Option<PathBuf> {
    find_executable_in_path(name, env::var_os("PATH").as_deref())
}

pub(super) fn find_executable_in_path(
    name: &str,
    search_path: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let candidates = if cfg!(target_os = "windows") {
        vec![name.to_string(), format!("{name}.exe")]
    } else {
        vec![name.to_string()]
    };
    search_path
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .flat_map(|directory| {
            candidates
                .iter()
                .map(move |candidate| directory.join(candidate))
        })
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
}

pub(super) fn valid_tmux_session_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && name
            .chars()
            .all(|character| !character.is_control() && !character.is_whitespace())
}

pub(super) fn discover_tmux_sessions() -> Vec<String> {
    let Some(tmux) = find_executable("tmux") else {
        return Vec::new();
    };
    let mut command = std::process::Command::new(tmux);
    command.args(["list-sessions", "-F", "#{session_name}"]);
    let Some(output) = bounded_discovery_output(&mut command) else {
        return Vec::new();
    };
    let Ok(source) = String::from_utf8(output) else {
        return Vec::new();
    };
    let mut sessions = source
        .lines()
        .map(str::trim)
        .filter(|name| valid_tmux_session_name(name))
        .map(str::to_string)
        .take(256)
        .collect::<Vec<_>>();
    sessions.sort();
    sessions.dedup();
    sessions
}

pub(super) fn bounded_discovery_output(command: &mut std::process::Command) -> Option<Vec<u8>> {
    use command_group::CommandGroup as _;
    use std::{io::Read as _, process::Stdio, sync::mpsc};

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut group = command.group();
    #[cfg(windows)]
    group.creation_flags(0x08000000); // CREATE_NO_WINDOW
    struct Child(command_group::GroupChild);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Child(group.spawn().ok()?);
    let output = child.0.inner().stdout.take()?;
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = output
            .take(64 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = send.send(result);
    });
    let deadline = Instant::now() + Duration::from_millis(500);
    let bytes = receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
        .ok()?;
    if bytes.len() > 64 * 1024 {
        return None;
    }
    loop {
        if let Some(status) = child.0.try_wait().ok()? {
            return status.success().then_some(bytes);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
