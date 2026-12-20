//! Remote sessions, quick connect, and task execution.
use super::clipboard::validated_file_url;
use super::shell::{
    ensure_local_forward_ports_available, find_executable, pty_notifier, valid_tmux_session_name,
};
use super::workspace_storage::{resolve_project_directory, settings_path};
use super::*;
use std::fs::OpenOptions;

impl TerminalWorkspace {
    pub(super) fn open_remote(&mut self, profile_id: &str, sftp: bool, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            self.status = SharedString::from(format!("SSH profile not found: {profile_id}"));
            cx.notify();
            return;
        };
        let program_name = if sftp { "sftp" } else { "ssh" };
        let Some(program) = find_executable(program_name) else {
            self.status =
                SharedString::from(format!("OpenSSH `{program_name}` was not found on PATH"));
            cx.notify();
            return;
        };
        let arguments = if sftp {
            profile.sftp_command_args()
        } else {
            profile.command_args()
        };
        if !sftp && let Err(error) = ensure_local_forward_ports_available(&profile) {
            self.status = SharedString::from(format!("Could not start SSH: {error}"));
            cx.notify();
            return;
        }
        let notify = pty_notifier(&self.output_events);
        let session = LocalPtySession::spawn_command_with_args_and_notifier(
            program,
            arguments,
            TERMINAL_COLUMNS,
            TERMINAL_ROWS,
            notify,
        );
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let protocol = if sftp { "SFTP" } else { "SSH" };
        let title = SharedString::from(format!("{protocol} {}", profile.label));
        let shell = SharedString::from(format!(
            "{}:{}",
            if sftp { "sftp" } else { "ssh" },
            profile.id
        ));
        let model = Rc::new(RefCell::new(
            TerminalModel::new(TERMINAL_COLUMNS, TERMINAL_ROWS)
                .max_scrollback(self.settings.scrollback_lines)
                .max_scrollback_bytes(16 * 1024 * 1024)
                .ambiguous_width(self.settings.ambiguous_width == 2),
        ));
        let (session, status, lifecycle) = match session {
            Ok(session) => (
                Some(session),
                TerminalTabStatus::running(),
                PaneLifecycle::Starting,
            ),
            Err(error) => {
                model
                    .borrow_mut()
                    .write(&format!("failed to start {protocol}: {error}\r\n"));
                (
                    None,
                    TerminalTabStatus::exited(-1),
                    PaneLifecycle::Failed(SharedString::from(error.to_string())),
                )
            }
        };
        let pane = TerminalPane {
            id: id.clone(),
            title: title.clone(),
            custom_title: false,
            shell: shell.clone(),
            working_directory: None,
            model,
            ssh_launch: (!sftp && session.is_some()).then(|| Arc::new(profile.clone())),
            session,
            status,
            input_state: cx.new(|_| TerminalInputState::new()),
            focus: cx.focus_handle(),
            last_bell_sequence: 0,
            last_notification_sequence: 0,
            visual_attention_deadline: None,
            lifecycle,
            reader_closed_deadline: None,
            reconnect_attempts: 0,
            reconnect_deadline: None,
        };
        self.layout.insert_tab(
            self.active_stack_id.as_ref(),
            DockTab::new(id.clone(), title, shell),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.settings
            .recent_remote_profiles
            .retain(|recent| recent != profile_id);
        self.settings
            .recent_remote_profiles
            .insert(0, profile_id.to_string());
        self.settings.recent_remote_profiles.truncate(20);
        if let Ok(path) = settings_path()
            && let Err(error) = self.settings.write(&path)
        {
            self.log_diagnostic(
                DiagnosticLevel::Warning,
                "settings",
                &format!("Could not store recent remote profile: {error}"),
            );
        }
        self.status = SharedString::from(format!(
            "Opened {protocol} connection to {}",
            profile.destination()
        ));
        self.mark_structure_changed();
        cx.notify();
    }

    pub(super) fn show_quick_connect(
        &mut self,
        protocol: RemoteProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_value.clear();
        let (placeholder, accessible_label) = match protocol {
            RemoteProtocol::Project => ("Project directory", "Project directory"),
            RemoteProtocol::Tmux => ("session-name", "New tmux session name"),
            RemoteProtocol::Ssh | RemoteProtocol::Sftp => ("user@host:port", "Remote destination"),
        };
        self.remote_input =
            Self::create_remote_input(String::new(), placeholder, accessible_label, cx);
        self.remote_protocol = Some(protocol);
        cx.notify();
        self.remote_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub(super) fn run_task(
        &mut self,
        profile_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(label) = self
            .settings
            .task_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| profile.label.clone())
        else {
            self.status = SharedString::from(format!("Task profile not found: {profile_id}"));
            cx.notify();
            return;
        };
        let count = self.panes.len();
        self.add_terminal(&format!("task:{profile_id}"), window, cx);
        if self.panes.len() == count {
            return;
        }
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            pane.title = SharedString::from(label.clone());
        }
        self.status = SharedString::from(format!("Started task {label}"));
        self.mark_structure_changed();
        cx.notify();
    }

    pub(super) fn commit_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(protocol) = self.remote_protocol else {
            return;
        };
        if protocol == RemoteProtocol::Project {
            match resolve_project_directory(&self.remote_value) {
                Ok(directory) => {
                    self.remote_protocol = None;
                    self.open_project_window(directory, Vec::new(), None, cx);
                }
                Err(error) => {
                    self.status = SharedString::from(format!("Invalid project directory: {error}"));
                    cx.notify();
                }
            }
            return;
        }
        if protocol == RemoteProtocol::Tmux {
            let name = self.remote_value.trim().to_string();
            if !valid_tmux_session_name(&name) {
                self.status = SharedString::from("Invalid tmux session name");
                cx.notify();
                return;
            }
            self.remote_protocol = None;
            self.add_terminal(&format!("tmux-new:{name}"), window, cx);
            return;
        }
        let mut profile = match quick_connect_profile(&self.remote_value) {
            Ok(profile) => profile,
            Err(error) => {
                self.status = SharedString::from(format!("Invalid remote destination: {error}"));
                cx.notify();
                return;
            }
        };
        assign_unique_profile_id(&mut profile, &self.ssh_profiles);
        let id = self
            .ssh_profiles
            .iter()
            .find(|existing| {
                existing.host == profile.host
                    && existing.user == profile.user
                    && existing.port == profile.port
                    && existing.inherit_ssh_port == profile.inherit_ssh_port
                    && existing.use_ssh_config == profile.use_ssh_config
            })
            .map_or_else(|| profile.id.clone(), |existing| existing.id.clone());
        if !self.ssh_profiles.iter().any(|existing| existing.id == id) {
            self.settings.ssh_profiles.push(profile.clone());
            self.ssh_profiles.push(profile);
            if let Ok(path) = settings_path()
                && let Err(error) = self.settings.write(&path)
            {
                self.status =
                    SharedString::from(format!("Could not save quick-connect profile: {error}"));
            }
            self.refresh_application_menus(cx);
        }
        self.remote_protocol = None;
        if protocol == RemoteProtocol::Sftp {
            self.open_sftp_browser(&id, cx);
        } else {
            self.open_remote(&id, false, cx);
            self.focus_active_terminal_next_frame(window, cx);
        }
    }

    pub(super) fn open_ssh_config(&mut self, cx: &mut Context<Self>) {
        let Some(home) = platform_home_directory() else {
            self.status = SharedString::from("SSH config is unavailable: home directory not found");
            cx.notify();
            return;
        };
        let directory = home.join(".ssh");
        let path = directory.join("config");
        let result = fs::create_dir_all(&directory).and_then(|_| {
            let mut options = OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            options.open(&path).map(|_| ())
        });
        if let Err(error) = result {
            self.status = SharedString::from(format!("Could not open SSH config: {error}"));
        } else if let Some(url) = validated_file_url(&path.to_string_lossy(), None) {
            cx.open_url(&url);
            self.status = SharedString::from("Opened SSH config");
        }
        cx.notify();
    }
}

pub(super) fn classify_remote_output(output: &str) -> Option<(PaneLifecycle, String)> {
    let normalized = output.to_ascii_lowercase();
    if normalized.contains("remote host identification has changed")
        || normalized.contains("host key verification failed")
    {
        let message = "SSH host-key verification failed; review the terminal details".to_string();
        return Some((PaneLifecycle::Failed(message.clone().into()), message));
    }
    if normalized.contains("are you sure you want to continue connecting")
        || normalized.contains("the authenticity of host")
    {
        let message = "SSH host fingerprint confirmation requires attention".to_string();
        return Some((
            PaneLifecycle::RequiresAttention(message.clone().into()),
            message,
        ));
    }
    if normalized.contains("permission denied")
        || normalized.contains("authentication failed")
        || normalized.contains("too many authentication failures")
    {
        let message =
            "SSH authentication failed; review the terminal details and retry".to_string();
        return Some((PaneLifecycle::Failed(message.clone().into()), message));
    }
    if normalized.contains("connection closed")
        || normalized.contains("connection reset")
        || normalized.contains("connection timed out")
        || normalized.contains("connection refused")
    {
        let message =
            "Remote connection disconnected; use Restart to reconnect explicitly".to_string();
        return Some((PaneLifecycle::Disconnected, message));
    }
    None
}

pub(super) fn reconnect_delay_for(
    shell: &str,
    exit_code: i32,
    attempts: u8,
    profiles: &[SshProfile],
) -> Option<Duration> {
    let profile_id = shell
        .strip_prefix("ssh:")
        .or_else(|| shell.strip_prefix("sftp:"))?;
    let profile = profiles.iter().find(|profile| profile.id == profile_id)?;
    let enabled = match profile.reconnect_policy {
        ReconnectPolicy::Never => false,
        ReconnectPolicy::OnFailure => exit_code != 0,
        ReconnectPolicy::Always => true,
    };
    (enabled && attempts < profile.reconnect_max_attempts).then(|| {
        Duration::from_millis(
            profile
                .reconnect_delay_ms
                .saturating_mul(u64::from(attempts) + 1)
                .min(60_000),
        )
    })
}
