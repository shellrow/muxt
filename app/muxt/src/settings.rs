use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use gpui::Keystroke;
use muxt_terminal::default_ansi_palette;
use serde::{Deserialize, Serialize};

use crate::commands::WorkspaceCommand;

const SETTINGS_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BellBehavior {
    None,
    #[default]
    Visual,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkActivationModifier {
    #[default]
    Secondary,
    Alt,
    Control,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    HighContrastDark,
    HighContrastLight,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorPreference {
    #[default]
    Application,
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    #[serde(skip)]
    pub(crate) source_bytes: RefCell<Option<Vec<u8>>>,
    pub version: u32,
    pub autosave_delay_ms: u64,
    pub sftp_transfer_timeout_seconds: u64,
    pub keymap: BTreeMap<String, String>,
    pub keymap_macos: BTreeMap<String, String>,
    pub keymap_linux: BTreeMap<String, String>,
    pub keymap_windows: BTreeMap<String, String>,
    pub ssh_profiles: Vec<SshProfile>,
    pub default_profile: String,
    pub startup_directory: Option<PathBuf>,
    pub shell_arguments: Vec<String>,
    pub shell_environment: BTreeMap<String, String>,
    pub login_shell: bool,
    pub terminal_font_size: u16,
    pub terminal_font_family: String,
    pub terminal_font_weight: u16,
    pub terminal_line_height_percent: u16,
    pub terminal_ligatures: bool,
    pub cursor: CursorPreference,
    pub ansi_palette: [[u8; 3]; 16],
    pub theme: ThemePreference,
    pub bell_behavior: BellBehavior,
    pub reduced_motion: bool,
    pub ambiguous_width: u8,
    pub scrollback_lines: usize,
    pub navigator_visible: bool,
    pub navigator_width: u16,
    pub confirm_close_running: bool,
    pub confirm_close_idle_shells: bool,
    pub profile_close_confirmation: BTreeMap<String, bool>,
    pub confirm_multiline_paste: bool,
    pub copy_on_select: bool,
    pub debug_logging: bool,
    pub diagnostic_log_max_bytes: u64,
    pub diagnostic_log_files: usize,
    pub link_activation_modifier: LinkActivationModifier,
    pub recent_remote_profiles: Vec<String>,
    pub task_profiles: Vec<TaskProfile>,
    pub crash_reports_enabled: bool,
    pub performance_tracing_enabled: bool,
    pub terminal_notifications: bool,
    pub workspace_templates: Vec<WorkspaceTemplate>,
    pub named_workspaces: Vec<NamedWorkspace>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshProfile {
    pub id: String,
    pub label: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<PathBuf>,
    /// Pass the profile id to OpenSSH so it resolves the complete SSH config.
    #[serde(default)]
    pub use_ssh_config: bool,
    /// Let OpenSSH resolve the port when Quick Connect omitted it.
    #[serde(default)]
    pub inherit_ssh_port: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    #[serde(default)]
    pub notifications: bool,
    #[serde(default)]
    pub reconnect_policy: ReconnectPolicy,
    #[serde(default = "default_reconnect_delay_ms")]
    pub reconnect_delay_ms: u64,
    #[serde(default = "default_reconnect_attempts")]
    pub reconnect_max_attempts: u8,
    #[serde(default)]
    pub keepalive_seconds: u16,
    #[serde(default)]
    pub connect_on_startup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_working_directory: Option<String>,
    #[serde(default)]
    pub port_forwards: Vec<SshPortForward>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconnectPolicy {
    #[default]
    Never,
    OnFailure,
    Always,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortForwardDirection {
    Local,
    Remote,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshPortForward {
    pub direction: PortForwardDirection,
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskProfile {
    pub id: String,
    pub label: String,
    pub executable: PathBuf,
    #[serde(default)]
    pub arguments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default = "default_task_confirmation")]
    pub confirm_before_run: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTemplate {
    pub id: String,
    pub label: String,
    pub project_directory: PathBuf,
    #[serde(default)]
    pub profiles: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedWorkspace {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub last_opened_ms: u128,
}

impl Default for AppSettings {
    fn default() -> Self {
        let keymap = WorkspaceCommand::ALL
            .into_iter()
            .filter_map(|command| {
                command
                    .default_binding()
                    .map(|binding| (command.id().to_string(), binding.to_string()))
            })
            .collect();
        Self {
            source_bytes: RefCell::new(None),
            version: SETTINGS_VERSION,
            autosave_delay_ms: 500,
            sftp_transfer_timeout_seconds: 3600,
            keymap,
            keymap_macos: BTreeMap::new(),
            keymap_linux: BTreeMap::new(),
            keymap_windows: BTreeMap::new(),
            ssh_profiles: Vec::new(),
            default_profile: "default".into(),
            startup_directory: None,
            shell_arguments: Vec::new(),
            shell_environment: BTreeMap::new(),
            login_shell: false,
            terminal_font_size: 14,
            terminal_font_family: String::new(),
            terminal_font_weight: 400,
            terminal_line_height_percent: 135,
            terminal_ligatures: false,
            cursor: CursorPreference::Application,
            ansi_palette: default_ansi_palette(),
            theme: ThemePreference::Dark,
            bell_behavior: BellBehavior::Visual,
            reduced_motion: false,
            ambiguous_width: 1,
            scrollback_lines: 10_000,
            navigator_visible: false,
            navigator_width: 240,
            confirm_close_running: true,
            confirm_close_idle_shells: false,
            profile_close_confirmation: BTreeMap::new(),
            confirm_multiline_paste: true,
            copy_on_select: false,
            debug_logging: false,
            diagnostic_log_max_bytes: 1024 * 1024,
            diagnostic_log_files: 3,
            link_activation_modifier: LinkActivationModifier::Secondary,
            recent_remote_profiles: Vec::new(),
            task_profiles: Vec::new(),
            crash_reports_enabled: false,
            performance_tracing_enabled: false,
            terminal_notifications: false,
            workspace_templates: Vec::new(),
            named_workspaces: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        let backup = path.with_extension("json.bak");
        if !path.exists() && !backup.exists() {
            let settings = Self::default();
            settings.write(path)?;
            return Ok(settings);
        }
        let bytes = crate::storage::read_bounded(if path.exists() { path } else { &backup })?;
        let settings = Self::decode_json(&bytes)?;
        if path.exists() {
            *settings.source_bytes.borrow_mut() = Some(bytes);
        }
        Ok(settings)
    }

    pub fn adopt_source(&self, previous: &Self) {
        self.source_bytes
            .replace(previous.source_bytes.borrow().clone());
    }

    pub fn replace_explicitly(&self, path: &Path) -> anyhow::Result<()> {
        self.source_bytes.replace(if path.exists() {
            Some(crate::storage::read_bounded(path)?)
        } else {
            None
        });
        self.write(path)
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("settings-lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .map_err(|_| anyhow::anyhow!("settings are being saved by another window; retry"))?;
        // Explicit unlock also releases copies inherited by a concurrent fork.
        struct SaveLock(fs::File);
        impl Drop for SaveLock {
            fn drop(&mut self) {
                let _ = fs2::FileExt::unlock(&self.0);
            }
        }
        let _lock = SaveLock(lock);
        let current = if path.exists() {
            Some(crate::storage::read_bounded(path)?)
        } else {
            None
        };
        anyhow::ensure!(
            current == *self.source_bytes.borrow(),
            "settings changed on disk; reload before saving to avoid overwriting another editor"
        );
        let bytes = serde_json::to_vec_pretty(self)?;
        anyhow::ensure!(
            bytes.len() as u64 <= crate::storage::MAX_STATE_BYTES,
            "settings exceed the 8 MiB limit"
        );
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        self.source_bytes.replace(Some(bytes));
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub fn export_json(&self) -> anyhow::Result<String> {
        let mut export = self.clone();
        for profile in &mut export.ssh_profiles {
            profile.identity_file = None;
        }
        export.startup_directory = None;
        export.shell_arguments.clear();
        export.shell_environment.clear();
        export.task_profiles.clear();
        export.workspace_templates.clear();
        Ok(serde_json::to_string_pretty(&export)?)
    }

    pub fn import_json(source: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            source.len() as u64 <= crate::storage::MAX_STATE_BYTES,
            "settings exceed the 8 MiB limit"
        );
        Self::decode_json(source.as_bytes())
    }

    fn decode_json(bytes: &[u8]) -> anyhow::Result<Self> {
        let mut source: serde_json::Value = serde_json::from_slice(bytes)?;
        if source.get("version").and_then(serde_json::Value::as_u64) == Some(0) {
            source["version"] = serde_json::Value::from(SETTINGS_VERSION);
        }
        let mut settings: Self = serde_json::from_value(source)?;
        settings.migrate_shortcuts();
        for (command, binding) in Self::default().keymap {
            settings.keymap.entry(command).or_insert(binding);
        }
        settings.validate()?;
        Ok(settings)
    }

    fn migrate_shortcuts(&mut self) {
        if !cfg!(target_os = "macos") {
            migrate_control_shortcuts(&mut self.keymap);
        }
        migrate_control_shortcuts(&mut self.keymap_linux);
        migrate_control_shortcuts(&mut self.keymap_windows);
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (30..=86400).contains(&self.sftp_transfer_timeout_seconds),
            "SFTP transfer timeout must be between 30 and 86400 seconds"
        );
        anyhow::ensure!(
            self.version == SETTINGS_VERSION,
            "unsupported settings version {}",
            self.version
        );
        anyhow::ensure!(
            (100..=10_000).contains(&self.autosave_delay_ms),
            "autosave_delay_ms must be between 100 and 10000"
        );
        anyhow::ensure!(
            (8..=48).contains(&self.terminal_font_size),
            "terminal_font_size must be between 8 and 48"
        );
        anyhow::ensure!(
            matches!(self.ambiguous_width, 1 | 2),
            "ambiguous_width must be 1 or 2"
        );
        anyhow::ensure!(
            (100..=900).contains(&self.terminal_font_weight)
                && self.terminal_font_weight.is_multiple_of(50),
            "terminal_font_weight must be between 100 and 900 in steps of 50"
        );
        anyhow::ensure!(
            (100..=250).contains(&self.terminal_line_height_percent),
            "terminal_line_height_percent must be between 100 and 250"
        );
        anyhow::ensure!(
            self.terminal_font_family.len() <= 256
                && !self.terminal_font_family.chars().any(char::is_control),
            "terminal_font_family is invalid"
        );
        anyhow::ensure!(
            self.scrollback_lines <= 1_000_000,
            "scrollback_lines must not exceed 1000000"
        );
        anyhow::ensure!(
            (160..=480).contains(&self.navigator_width),
            "navigator_width must be between 160 and 480"
        );
        anyhow::ensure!(
            (64 * 1024..=10 * 1024 * 1024).contains(&self.diagnostic_log_max_bytes),
            "diagnostic_log_max_bytes must be between 65536 and 10485760"
        );
        anyhow::ensure!(
            (1..=10).contains(&self.diagnostic_log_files),
            "diagnostic_log_files must be between 1 and 10"
        );
        anyhow::ensure!(
            self.recent_remote_profiles.len() <= 20,
            "recent_remote_profiles must not contain more than 20 entries"
        );
        anyhow::ensure!(
            !self.default_profile.trim().is_empty() && !self.default_profile.contains('\0'),
            "default_profile is invalid"
        );
        anyhow::ensure!(
            self.shell_arguments.len() <= 256
                && self
                    .shell_arguments
                    .iter()
                    .all(|argument| argument.len() <= 4096 && !argument.contains('\0')),
            "shell_arguments are invalid"
        );
        anyhow::ensure!(
            self.shell_environment.len() <= 256
                && self
                    .shell_environment
                    .keys()
                    .all(|key| valid_environment_key(key))
                && self
                    .shell_environment
                    .values()
                    .all(|value| value.len() <= 64 * 1024 && !value.contains('\0')),
            "shell_environment is invalid"
        );
        validate_keymap(&self.effective_keymap(), true, current_platform())?;
        validate_keymap(&self.keymap_macos, true, KeymapPlatform::Macos)?;
        validate_keymap(&self.keymap_linux, true, KeymapPlatform::Linux)?;
        validate_keymap(&self.keymap_windows, true, KeymapPlatform::Windows)?;
        let mut ids = HashSet::new();
        for profile in &self.ssh_profiles {
            profile.validate()?;
            anyhow::ensure!(ids.insert(&profile.id), "duplicate SSH profile id");
        }
        let mut task_ids = HashSet::new();
        for task in &self.task_profiles {
            task.validate()?;
            anyhow::ensure!(task_ids.insert(&task.id), "duplicate task profile id");
        }
        let mut template_ids = HashSet::new();
        for template in &self.workspace_templates {
            template.validate()?;
            anyhow::ensure!(
                template_ids.insert(&template.id),
                "duplicate workspace template id"
            );
        }
        anyhow::ensure!(
            self.named_workspaces.len() <= 100,
            "named_workspaces must not contain more than 100 entries"
        );
        let mut workspace_ids = HashSet::new();
        for workspace in &self.named_workspaces {
            workspace.validate()?;
            anyhow::ensure!(
                workspace_ids.insert(if cfg!(windows) {
                    workspace.id.to_ascii_lowercase()
                } else {
                    workspace.id.clone()
                }),
                "duplicate named workspace id"
            );
        }
        Ok(())
    }

    fn current_platform_keymap(&self) -> &BTreeMap<String, String> {
        if cfg!(target_os = "macos") {
            &self.keymap_macos
        } else if cfg!(target_os = "windows") {
            &self.keymap_windows
        } else {
            &self.keymap_linux
        }
    }

    pub fn effective_keymap(&self) -> BTreeMap<String, String> {
        let mut bindings = self.keymap.clone();
        bindings.extend(self.current_platform_keymap().clone());
        bindings
    }

    pub fn set_binding(&mut self, command: WorkspaceCommand, binding: String) {
        let overrides = if cfg!(target_os = "macos") {
            &mut self.keymap_macos
        } else if cfg!(windows) {
            &mut self.keymap_windows
        } else {
            &mut self.keymap_linux
        };
        if let Some(value) = overrides.get_mut(command.id()) {
            *value = binding;
        } else {
            self.keymap.insert(command.id().into(), binding);
        }
    }

    pub fn binding_for(&self, command: WorkspaceCommand) -> Option<&str> {
        self.current_platform_keymap()
            .get(command.id())
            .or_else(|| self.keymap.get(command.id()))
            .map(String::as_str)
            .filter(|binding| !binding.trim().is_empty())
    }

    pub fn display_binding_for(&self, command: WorkspaceCommand) -> Option<String> {
        let binding = self.binding_for(command)?;
        binding
            .split_whitespace()
            .map(Keystroke::parse)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .map(|keys| {
                keys.into_iter()
                    .map(|key| key.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
    }

    pub fn merged_ssh_profiles(&self) -> Vec<SshProfile> {
        let mut profiles = self.ssh_profiles.clone();
        let mut profile_ids = profiles
            .iter()
            .map(|profile| profile.id.clone())
            .collect::<HashSet<_>>();
        if let Some(path) = default_ssh_config_path()
            && let Ok(discovered) = discover_ssh_profiles(&path)
        {
            profiles.extend(
                discovered
                    .into_iter()
                    .filter(|profile| profile_ids.insert(profile.id.clone())),
            );
        }
        // Keep saved profiles in their configured order. Rank only discovered hosts by recency.
        profiles[self.ssh_profiles.len()..].sort_by(|left, right| {
            let left_recent = self
                .recent_remote_profiles
                .iter()
                .position(|id| id == &left.id);
            let right_recent = self
                .recent_remote_profiles
                .iter()
                .position(|id| id == &right.id);
            left_recent
                .unwrap_or(usize::MAX)
                .cmp(&right_recent.unwrap_or(usize::MAX))
                .then_with(|| left.label.cmp(&right.label))
        });
        profiles
    }
}

impl TaskProfile {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.id.trim().is_empty(), "task profile id is empty");
        anyhow::ensure!(!self.label.trim().is_empty(), "task profile label is empty");
        anyhow::ensure!(
            !self.executable.as_os_str().is_empty(),
            "task profile executable is empty"
        );
        anyhow::ensure!(
            !self.executable.as_os_str().as_encoded_bytes().contains(&0)
                && self
                    .arguments
                    .iter()
                    .chain(self.environment.values())
                    .all(|s| !s.contains('\0')),
            "task profile contains a NUL byte"
        );
        anyhow::ensure!(
            self.arguments.len() <= 256,
            "task profile has too many arguments"
        );
        anyhow::ensure!(
            self.environment.len() <= 256,
            "task profile has too many environment entries"
        );
        anyhow::ensure!(
            self.environment
                .keys()
                .all(|key| valid_environment_key(key)),
            "task profile environment contains an invalid key"
        );
        Ok(())
    }
}

const fn default_task_confirmation() -> bool {
    true
}

impl WorkspaceTemplate {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.id.trim().is_empty(), "workspace template id is empty");
        anyhow::ensure!(
            !self.label.trim().is_empty(),
            "workspace template label is empty"
        );
        anyhow::ensure!(
            !self.project_directory.as_os_str().is_empty(),
            "workspace template project directory is empty"
        );
        anyhow::ensure!(
            self.profiles.len() <= 16,
            "workspace template has too many profiles"
        );
        anyhow::ensure!(
            self.profiles
                .iter()
                .all(|profile| !profile.trim().is_empty() && profile.len() <= 256),
            "workspace template contains an invalid profile"
        );
        let mut profiles = HashSet::new();
        anyhow::ensure!(
            self.profiles.iter().all(|profile| profiles.insert(profile)),
            "workspace template contains duplicate profiles"
        );
        Ok(())
    }
}

impl NamedWorkspace {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            valid_storage_id(&self.id)
                && (!cfg!(windows) || !crate::storage::windows_reserved_name(&self.id)),
            "named workspace id must contain 1-64 ASCII letters, numbers, underscores, or hyphens and must not be a reserved device name"
        );
        anyhow::ensure!(
            !self.label.trim().is_empty()
                && self.label.chars().count() <= 128
                && !self.label.chars().any(char::is_control),
            "named workspace label is invalid"
        );
        Ok(())
    }
}

fn valid_storage_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_environment_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
fn platform_keymap_field() -> &'static str {
    match current_platform() {
        KeymapPlatform::Macos => "keymap_macos",
        KeymapPlatform::Linux => "keymap_linux",
        KeymapPlatform::Windows => "keymap_windows",
    }
}

#[derive(Clone, Copy)]
enum KeymapPlatform {
    Macos,
    Linux,
    Windows,
}

const fn current_platform() -> KeymapPlatform {
    if cfg!(target_os = "macos") {
        KeymapPlatform::Macos
    } else if cfg!(target_os = "windows") {
        KeymapPlatform::Windows
    } else {
        KeymapPlatform::Linux
    }
}

fn validate_keymap(
    keymap: &BTreeMap<String, String>,
    check_conflicts: bool,
    platform: KeymapPlatform,
) -> anyhow::Result<()> {
    let mut bindings = HashSet::new();
    for (command, binding) in keymap {
        if binding.trim().is_empty() {
            continue;
        }
        anyhow::ensure!(
            WorkspaceCommand::from_id(command).is_some(),
            "unknown keymap command `{command}`"
        );
        let keys = binding
            .split_whitespace()
            .map(|keystroke| {
                let explicit = keystroke
                    .split('-')
                    .map(|part| {
                        if part.eq_ignore_ascii_case("secondary") {
                            match platform {
                                KeymapPlatform::Macos => "cmd",
                                KeymapPlatform::Linux | KeymapPlatform::Windows => "ctrl",
                            }
                        } else {
                            part
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("-");
                Keystroke::parse(&explicit)
                    .with_context(|| format!("invalid key binding `{binding}` for `{command}`"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        anyhow::ensure!(
            !check_conflicts || bindings.insert(keys),
            "duplicate key binding `{binding}`"
        );
        anyhow::ensure!(
            !reserved_shortcut_conflict(command, binding, platform),
            "key binding `{binding}` for `{command}` is reserved by the operating system"
        );
    }
    Ok(())
}

fn migrate_control_shortcuts(keymap: &mut BTreeMap<String, String>) {
    use WorkspaceCommand::*;
    // Only replace the old defaults that collapsed two modifiers into Ctrl.
    // Other user bindings and explicit unbindings retain their values.
    for (command, old, new) in [
        (FocusPaneLeft, "secondary-ctrl-shift-left", "alt-shift-left"),
        (
            FocusPaneRight,
            "secondary-ctrl-shift-right",
            "alt-shift-right",
        ),
        (FocusPaneUp, "secondary-ctrl-shift-up", "alt-shift-up"),
        (FocusPaneDown, "secondary-ctrl-shift-down", "alt-shift-down"),
        (
            MoveTabToPreviousPane,
            "secondary-ctrl-alt-left",
            "ctrl-alt-pageup",
        ),
        (
            MoveTabToNextPane,
            "secondary-ctrl-alt-right",
            "ctrl-alt-pagedown",
        ),
    ] {
        if let Some(binding) = keymap.get_mut(command.id())
            && binding == old
        {
            *binding = new.into();
        }
    }
}

fn reserved_shortcut_conflict(command: &str, binding: &str, platform: KeymapPlatform) -> bool {
    let normalized = binding.trim().to_ascii_lowercase();
    match platform {
        KeymapPlatform::Macos => {
            (matches!(normalized.as_str(), "secondary-h" | "cmd-h" | "super-h")
                && command != WorkspaceCommand::HideApplication.id())
                || (matches!(
                    normalized.as_str(),
                    "secondary-alt-h" | "cmd-alt-h" | "super-alt-h"
                ) && command != WorkspaceCommand::HideOtherApplications.id())
                || (matches!(normalized.as_str(), "secondary-m" | "cmd-m" | "super-m")
                    && command != WorkspaceCommand::MinimizeWindow.id())
                || (matches!(normalized.as_str(), "secondary-q" | "cmd-q" | "super-q")
                    && command != WorkspaceCommand::Quit.id())
        }
        KeymapPlatform::Linux | KeymapPlatform::Windows => {
            normalized == "alt-f4" && command != WorkspaceCommand::CloseWindow.id()
        }
    }
}

impl SshProfile {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.id.trim().is_empty(), "SSH profile id is empty");
        anyhow::ensure!(!self.label.trim().is_empty(), "SSH profile label is empty");
        anyhow::ensure!(!self.host.trim().is_empty(), "SSH profile host is empty");
        anyhow::ensure!(self.port > 0, "SSH profile port must be positive");
        anyhow::ensure!(
            (250..=60_000).contains(&self.reconnect_delay_ms),
            "SSH reconnect delay must be between 250 and 60000 milliseconds"
        );
        anyhow::ensure!(
            self.reconnect_max_attempts <= 20,
            "SSH reconnect attempts must not exceed 20"
        );
        anyhow::ensure!(
            self.keepalive_seconds <= 3_600,
            "SSH keepalive must not exceed 3600 seconds"
        );
        anyhow::ensure!(self.port_forwards.len() <= 64, "too many SSH port forwards");
        let mut endpoints = HashSet::new();
        for forward in &self.port_forwards {
            forward.validate()?;
            anyhow::ensure!(
                endpoints.insert((
                    forward.direction,
                    forward.bind_host.clone(),
                    forward.bind_port
                )),
                "duplicate SSH port-forward endpoint"
            );
        }
        anyhow::ensure!(
            self.remote_working_directory.as_ref().is_none_or(|path| {
                !path.is_empty() && path.len() <= 4096 && !path.chars().any(char::is_control)
            }),
            "SSH remote working directory is invalid"
        );
        anyhow::ensure!(
            self.icon.as_ref().is_none_or(|icon| {
                !icon.is_empty() && icon.chars().count() <= 4 && !icon.chars().any(char::is_control)
            }),
            "SSH profile icon must contain one to four printable characters"
        );
        Ok(())
    }

    pub fn destination(&self) -> String {
        self.user
            .as_ref()
            .map(|user| format!("{user}@{}", self.host))
            .unwrap_or_else(|| self.host.clone())
    }

    pub fn command_args(&self) -> Vec<String> {
        let mut args = self.connection_options(true);
        if self.use_ssh_config {
            args.push("--".into());
            args.push(self.id.clone());
            return args;
        }
        if !self.inherit_ssh_port {
            args.extend(["-p".into(), self.port.to_string()]);
        }
        if let Some(identity_file) = &self.identity_file {
            args.push("-i".into());
            args.push(identity_file.to_string_lossy().into_owned());
        }
        if self.remote_working_directory.is_some() {
            args.push("-t".into());
        }
        args.push("--".into());
        args.push(self.destination());
        if let Some(directory) = &self.remote_working_directory {
            args.push(format!(
                "cd -- {} && exec \"${{SHELL:-/bin/sh}}\" -l",
                shell_quote(directory)
            ));
        }
        args
    }

    pub fn sftp_command_args(&self) -> Vec<String> {
        self.sftp_args(true)
    }

    /// The native browser speaks SFTP directly over the ssh subsystem.
    pub fn native_sftp_args(&self) -> Vec<String> {
        self.sftp_args(false)
    }

    fn sftp_args(&self, interactive: bool) -> Vec<String> {
        let mut args = self.connection_options(false);
        if self.use_ssh_config {
            args.push("--".into());
            args.push(self.id.clone());
            return args;
        }
        if !self.inherit_ssh_port {
            args.extend([
                if interactive { "-P" } else { "-p" }.into(),
                self.port.to_string(),
            ]);
        }
        if let Some(identity_file) = &self.identity_file {
            args.push("-i".into());
            args.push(identity_file.to_string_lossy().into_owned());
        }
        args.push("--".into());
        let destination = if interactive && self.host.contains(':') && !self.host.starts_with('[') {
            let host = format!("[{}]", self.host);
            self.user
                .as_ref()
                .map_or_else(|| host.clone(), |user| format!("{user}@{host}"))
        } else {
            self.destination()
        };
        args.push(destination);
        args
    }

    fn connection_options(&self, forward_ports: bool) -> Vec<String> {
        let mut args = Vec::new();
        if self.keepalive_seconds > 0 {
            args.extend([
                "-o".into(),
                format!("ServerAliveInterval={}", self.keepalive_seconds),
                "-o".into(),
                "ServerAliveCountMax=3".into(),
            ]);
        }
        if !forward_ports {
            return args;
        }
        for forward in &self.port_forwards {
            args.push(match forward.direction {
                PortForwardDirection::Local => "-L".into(),
                PortForwardDirection::Remote => "-R".into(),
            });
            args.push(forward.argument());
        }
        args
    }
}

impl SshPortForward {
    fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.bind_port > 0 && self.target_port > 0,
            "SSH port-forward ports must be positive"
        );
        for (label, host) in [("bind", &self.bind_host), ("target", &self.target_host)] {
            anyhow::ensure!(
                !host.is_empty()
                    && host.len() <= 255
                    && !host
                        .chars()
                        .any(|character| character.is_control() || character.is_whitespace()),
                "SSH port-forward {label} host is invalid"
            );
        }
        Ok(())
    }

    fn argument(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            bracket_forward_host(&self.bind_host),
            self.bind_port,
            bracket_forward_host(&self.target_host),
            self.target_port
        )
    }
}

fn bracket_forward_host(host: &str) -> String {
    if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn default_ssh_port() -> u16 {
    22
}

const fn default_reconnect_delay_ms() -> u64 {
    1_500
}

const fn default_reconnect_attempts() -> u8 {
    5
}

fn default_ssh_config_path() -> Option<PathBuf> {
    platform_home_directory().map(|home| home.join(".ssh/config"))
}

pub(crate) fn platform_home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn discover_ssh_profiles(path: &Path) -> anyhow::Result<Vec<SshProfile>> {
    let mut profiles = Vec::new();
    let mut visited = HashSet::new();
    discover_ssh_profiles_from(path, &mut visited, &mut profiles)?;
    let mut ids = HashSet::new();
    profiles.retain(|profile| ids.insert(profile.id.clone()));
    Ok(profiles)
}

fn ssh_config_tokens(line: &str) -> anyhow::Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '#' if quote.is_none() => break,
            '\"' | '\'' if quote == Some(character) => quote = None,
            '\"' | '\'' if quote.is_none() => quote = Some(character),
            '\\' if characters
                .peek()
                .is_some_and(|next| *next == '\"' || *next == '\\' || next.is_whitespace()) =>
            {
                token.push(characters.next().expect("peeked character"));
            }
            '=' if quote.is_none()
                && (tokens.is_empty() || (tokens.len() == 1 && token.is_empty())) =>
            {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            c if quote.is_none() && c.is_whitespace() => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            c => token.push(c),
        }
    }
    anyhow::ensure!(quote.is_none(), "unterminated quote in SSH config");
    if !token.is_empty() {
        tokens.push(token);
    }
    Ok(tokens)
}

fn discover_ssh_profiles_from(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
    profiles: &mut Vec<SshProfile>,
) -> anyhow::Result<()> {
    let identity = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(identity) {
        return Ok(());
    }
    anyhow::ensure!(
        visited.len() <= 128,
        "SSH Include exceeds the 128-file limit"
    );
    let source = String::from_utf8(crate::storage::read_bounded(path)?)?;
    let mut current_aliases = Vec::<String>::new();
    let mut host_name = None::<String>;
    let mut user = None::<String>;
    let mut port = 22;
    let mut identity_file = None::<PathBuf>;

    let flush = |profiles: &mut Vec<SshProfile>,
                 aliases: &mut Vec<String>,
                 host_name: &mut Option<String>,
                 user: &mut Option<String>,
                 port: &mut u16,
                 identity_file: &mut Option<PathBuf>| {
        for alias in aliases.drain(..) {
            if alias.contains(['*', '!', '?']) {
                continue;
            }
            profiles.push(SshProfile {
                id: alias.clone(),
                label: alias.clone(),
                host: host_name.clone().unwrap_or(alias),
                user: user.clone(),
                port: *port,
                identity_file: identity_file.clone(),
                use_ssh_config: true,
                inherit_ssh_port: true,
                icon: None,
                color: None,
                notifications: false,
                reconnect_policy: ReconnectPolicy::Never,
                reconnect_delay_ms: default_reconnect_delay_ms(),
                reconnect_max_attempts: default_reconnect_attempts(),
                keepalive_seconds: 0,
                connect_on_startup: false,
                remote_working_directory: None,
                port_forwards: Vec::new(),
            });
        }
        *host_name = None;
        *user = None;
        *port = 22;
        *identity_file = None;
    };

    for raw_line in source.lines() {
        let tokens = ssh_config_tokens(raw_line)?;
        let mut parts = tokens.iter().map(String::as_str);
        let Some(keyword) = parts.next() else {
            continue;
        };
        let values = parts.collect::<Vec<_>>();
        match keyword.to_ascii_lowercase().as_str() {
            "include" => {
                flush(
                    profiles,
                    &mut current_aliases,
                    &mut host_name,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                );
                for value in values {
                    let expanded = expand_home(value);
                    let pattern = if expanded.is_absolute() {
                        expanded
                    } else {
                        path.parent()
                            .unwrap_or_else(|| Path::new("."))
                            .join(expanded)
                    };
                    let pattern = pattern.to_string_lossy().into_owned();
                    for included in glob::glob(&pattern)
                        .with_context(|| format!("invalid SSH Include pattern `{pattern}`"))?
                        .flatten()
                    {
                        if included.is_file() {
                            discover_ssh_profiles_from(&included, visited, profiles)?;
                        }
                    }
                }
            }
            "host" => {
                flush(
                    profiles,
                    &mut current_aliases,
                    &mut host_name,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                );
                current_aliases = values.into_iter().map(str::to_string).collect();
            }
            "hostname" if !current_aliases.is_empty() => {
                host_name = values.first().map(|value| (*value).to_string());
            }
            "user" if !current_aliases.is_empty() => {
                user = values.first().map(|value| (*value).to_string());
            }
            "port" if !current_aliases.is_empty() => {
                port = values
                    .first()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(22);
            }
            "identityfile" if !current_aliases.is_empty() => {
                identity_file = values.first().map(|value| expand_home(value));
            }
            _ => {}
        }
    }
    flush(
        profiles,
        &mut current_aliases,
        &mut host_name,
        &mut user,
        &mut port,
        &mut identity_file,
    );
    Ok(())
}

fn expand_home(value: &str) -> PathBuf {
    if let Some(suffix) = value.strip_prefix("~/")
        && let Some(home) = platform_home_directory()
    {
        return home.join(suffix);
    }
    PathBuf::from(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_validation_compares_resolved_modifiers_and_chords() {
        let bindings = BTreeMap::from([
            (
                WorkspaceCommand::NewTerminal.id().into(),
                "secondary-shift-t".into(),
            ),
            (
                WorkspaceCommand::NewWindow.id().into(),
                "shift-ctrl-t".into(),
            ),
        ]);
        for platform in [KeymapPlatform::Linux, KeymapPlatform::Windows] {
            assert!(validate_keymap(&bindings, true, platform).is_err());
        }
        assert!(validate_keymap(&bindings, true, KeymapPlatform::Macos).is_ok());
        let chords = BTreeMap::from([
            (
                WorkspaceCommand::NewTerminal.id().into(),
                "ctrl-k ctrl-t".into(),
            ),
            (
                WorkspaceCommand::NewWindow.id().into(),
                "ctrl-k ctrl-n".into(),
            ),
        ]);
        assert!(validate_keymap(&chords, true, KeymapPlatform::Windows).is_ok());
    }

    #[test]
    fn legacy_control_shortcuts_migrate_on_load_and_import() {
        let mut settings = AppSettings::default();
        settings.keymap_linux.insert(
            WorkspaceCommand::MoveTabToNextPane.id().into(),
            "secondary-ctrl-alt-right".into(),
        );
        settings.keymap_windows = settings.keymap_linux.clone();
        settings
            .keymap_windows
            .insert(WorkspaceCommand::FocusPaneLeft.id().into(), "".into());
        let bytes = serde_json::to_string(&settings).expect("serialize legacy settings");
        let directory = tempfile::tempdir().expect("settings directory");
        let path = directory.path().join("settings.json");
        fs::write(&path, &bytes).expect("legacy settings");
        for migrated in [
            AppSettings::load_or_create(&path).expect("load migration"),
            AppSettings::import_json(&bytes).expect("import migration"),
        ] {
            assert_eq!(
                migrated.keymap_linux[WorkspaceCommand::MoveTabToNextPane.id()],
                "ctrl-alt-pagedown"
            );
            assert_eq!(
                migrated.keymap_windows[WorkspaceCommand::MoveTabToNextPane.id()],
                "ctrl-alt-pagedown"
            );
            assert_eq!(
                migrated.keymap_windows[WorkspaceCommand::FocusPaneLeft.id()],
                ""
            );
        }
        assert_eq!(fs::read_to_string(path).expect("source unchanged"), bytes);
    }

    #[test]
    fn stale_settings_writer_cannot_overwrite_another_editor() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("settings.json");
        let mut first = AppSettings::load_or_create(&path).expect("first reader");
        let mut stale = AppSettings::load_or_create(&path).expect("second reader");
        first.terminal_font_size = 16;
        first.write(&path).expect("first save");
        stale.terminal_font_size = 18;
        assert!(
            stale
                .write(&path)
                .expect_err("conflict")
                .to_string()
                .contains("changed on disk")
        );
        assert_eq!(
            AppSettings::load_or_create(&path)
                .expect("reload")
                .terminal_font_size,
            16
        );
        fs::write(&path, b"external edit").expect("external write");
        assert!(first.write(&path).is_err());
        assert_eq!(fs::read(&path).expect("read"), b"external edit");
    }

    #[test]
    fn ssh_destinations_cannot_be_interpreted_as_options() {
        let mut profile = crate::quick_connect_profile("example.test").expect("profile");
        for use_config in [false, true] {
            profile.use_ssh_config = use_config;
            profile.host = "-oProxyCommand=unexpected".into();
            profile.id = "-oProxyCommand=unexpected".into();
            for args in [profile.command_args(), profile.sftp_command_args()] {
                assert!(args.len() >= 2, "destination needs an option terminator");
                assert_eq!(args[args.len() - 2], "--");
                assert_eq!(
                    args.last().map(String::as_str),
                    Some("-oProxyCommand=unexpected")
                );
            }
        }
    }

    #[test]
    fn user_guide_settings_example_imports() {
        let example = include_str!("../../../docs/user-guide.md")
            .split_once("```json")
            .and_then(|(_, rest)| rest.split_once("```"))
            .expect("settings example")
            .0;
        let settings = AppSettings::import_json(example).expect("documented settings");
        assert_eq!(settings.ssh_profiles.len(), 1);
        assert_eq!(settings.workspace_templates.len(), 1);
    }

    #[test]
    fn invalid_process_configuration_is_rejected_before_launch() {
        for json in [
            r#"{"default_profile":" "}"#,
            r#"{"shell_arguments":["a\u0000b"]}"#,
            r#"{"shell_environment":{"A":"\u0000"}}"#,
        ] {
            let settings: AppSettings = serde_json::from_str(json).expect("valid settings JSON");
            assert!(settings.validate().is_err());
        }
    }

    #[test]
    fn defaults_have_valid_key_bindings() {
        AppSettings::default()
            .validate()
            .expect("defaults are valid");
    }

    #[test]
    fn ssh_discovery_preserves_quoted_includes_and_alias_arguments() {
        let directory = tempfile::tempdir().expect("test directory");
        let included = directory.path().join("hosts with # spaces");
        fs::write(&included, "Host = test-alias\nHostName 127.0.0.1\nPort=64609\nIdentityFile \"/tmp/key with spaces\"\n").expect("host config");
        let root = directory.path().join("config");
        fs::write(
            &root,
            format!("Include \"{}\" # comment\n", included.display()),
        )
        .expect("root config");
        let profiles = discover_ssh_profiles(&root).expect("discover quoted include");
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].port, 64609);
        assert_eq!(
            profiles[0].identity_file.as_deref(),
            Some(Path::new("/tmp/key with spaces"))
        );
        assert_eq!(profiles[0].command_args(), ["--", "test-alias"]);
        assert_eq!(profiles[0].sftp_command_args(), ["--", "test-alias"]);
    }

    #[test]
    #[ignore = "requires the isolated SSH harness"]
    fn native_sftp_over_ephemeral_ssh_discovered_profile() {
        let config = std::env::var("MUXT_TEST_SSH_CONFIG").expect("isolated config");
        let alias = std::env::var("MUXT_TEST_SSH_ALIAS").unwrap_or_else(|_| "target".into());
        let directory = tempfile::tempdir().expect("test directory");
        let root = directory.path().join("config");
        fs::write(&root, format!("Include \"{config}\"\n")).expect("quoted include");
        let profiles = discover_ssh_profiles(&root).expect("discover isolated profile");
        let profile = profiles
            .iter()
            .find(|p| p.id == alias)
            .expect("profile from include");
        for profile in [
            profile.clone(),
            crate::quick_connect_profile(&alias).expect("quick alias"),
        ] {
            // Exercise the same argument builders as the SSH tab and native browser.
            let mut args = vec![
                "-F".into(),
                root.to_string_lossy().into_owned(),
                "-oBatchMode=yes".into(),
            ];
            args.extend(profile.command_args());
            args.extend(["printf".into(), "muxt-profile-ok".into()]);
            let result = crate::sftp::run_sftp_script_cancellable(
                Path::new("ssh"),
                &args,
                "",
                std::time::Duration::from_secs(10),
                Default::default(),
            )
            .expect("SSH process");
            assert_eq!(result, "muxt-profile-ok");
            let mut args = vec!["-F".into(), root.to_string_lossy().into_owned()];
            args.extend(profile.native_sftp_args());
            crate::sftp::run_sftp_batch(
                Path::new("ssh"),
                &args,
                &[crate::sftp::SftpOperation::List(
                    crate::sftp::RemotePath::parse("/").expect("root path"),
                )],
                std::time::Duration::from_secs(10),
            )
            .expect("native SFTP with discovered config");
        }
    }

    #[test]
    fn ssh_config_discovery_ignores_wildcards_and_reads_options() {
        let directory =
            std::env::temp_dir().join(format!("muxt-ssh-config-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let path = directory.join("config");
        fs::write(
            &path,
            "Host *\n  ServerAliveInterval 30\nHost prod\n  HostName 10.0.0.2\n  User deploy\n  Port 2222\nHost jump staging\n  User ops\n",
        )
        .expect("SSH config is written");

        let profiles = discover_ssh_profiles(&path).expect("SSH config is parsed");
        assert_eq!(profiles.len(), 3);
        assert_eq!(profiles[0].destination(), "deploy@10.0.0.2");
        assert_eq!(profiles[0].port, 2222);
        assert_eq!(profiles[0].command_args(), vec!["--", "prod"]);
        assert_eq!(profiles[1].destination(), "ops@jump");
        assert_eq!(profiles[2].destination(), "ops@staging");

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn settings_roundtrip_and_reject_duplicate_bindings() {
        let directory =
            std::env::temp_dir().join(format!("muxt-settings-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let path = directory.join("settings.json");
        let settings = AppSettings::default();
        settings.write(&path).expect("settings are written");
        assert_eq!(
            AppSettings::load_or_create(&path).expect("settings are loaded"),
            settings
        );

        let mut updated = settings.clone();
        updated.autosave_delay_ms = 750;
        updated.write(&path).expect("settings are replaced");
        assert_eq!(
            AppSettings::load_or_create(&path).expect("updated settings are loaded"),
            updated
        );
        assert!(!path.with_extension("json.tmp").exists());
        assert!(!path.with_extension("json.bak").exists());

        let mut invalid = settings;
        invalid
            .keymap
            .insert("terminal.new".into(), "secondary-shift-p".into());
        assert!(invalid.validate().is_err());

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn corrupted_settings_are_reported_without_overwriting_user_data() {
        let directory =
            std::env::temp_dir().join(format!("muxt-corrupt-settings-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let path = directory.join("settings.json");
        let corrupted = b"{ this is not valid settings JSON";
        fs::write(&path, corrupted).expect("corrupted settings are written");

        let error = AppSettings::load_or_create(&path)
            .expect_err("corrupted settings must be surfaced to the startup fallback");
        assert!(error.to_string().contains("key must be a string"));
        assert_eq!(
            fs::read(&path).expect("settings remain readable"),
            corrupted
        );

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn settings_write_failure_leaves_no_partial_destination() {
        let directory =
            std::env::temp_dir().join(format!("muxt-settings-failure-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let blocked_parent = directory.join("not-a-directory");
        fs::write(&blocked_parent, b"occupied").expect("blocking file is created");
        let path = blocked_parent.join("settings.json");

        assert!(AppSettings::default().write(&path).is_err());
        assert!(!path.exists());
        assert!(!path.with_extension("json.tmp").exists());

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn settings_export_is_versioned_and_excludes_identity_paths() {
        let mut settings = AppSettings::default();
        settings.ssh_profiles.push(SshProfile {
            id: "production".into(),
            label: "Production".into(),
            host: "example.test".into(),
            user: Some("deploy".into()),
            port: 22,
            identity_file: Some(PathBuf::from("/private/key")),
            use_ssh_config: false,
            inherit_ssh_port: false,
            icon: None,
            color: None,
            notifications: false,
            reconnect_policy: ReconnectPolicy::Never,
            reconnect_delay_ms: default_reconnect_delay_ms(),
            reconnect_max_attempts: default_reconnect_attempts(),
            keepalive_seconds: 0,
            connect_on_startup: false,
            remote_working_directory: None,
            port_forwards: Vec::new(),
        });

        let exported = settings.export_json().expect("settings should export");
        assert!(exported.contains("\"version\": 1"));
        assert!(!exported.contains("/private/key"));
        let imported = AppSettings::import_json(&exported).expect("settings should import");
        assert_eq!(imported.ssh_profiles[0].identity_file, None);
    }

    #[test]
    fn task_profiles_validate_explicit_arguments_environment_and_secret_free_export() {
        let mut settings = AppSettings::default();
        settings.task_profiles.push(TaskProfile {
            id: "build".into(),
            label: "Build".into(),
            executable: PathBuf::from("cargo"),
            arguments: vec!["build".into(), "--workspace".into()],
            working_directory: Some(PathBuf::from("/tmp")),
            environment: BTreeMap::from([("RUST_BACKTRACE".into(), "1".into())]),
            confirm_before_run: true,
        });
        settings.validate().expect("task profile should be valid");
        let export = settings.export_json().expect("settings should export");
        assert!(!export.contains("RUST_BACKTRACE"));

        settings.task_profiles[0]
            .environment
            .insert("INVALID-KEY".into(), "value".into());
        assert!(settings.validate().is_err());
    }

    #[test]
    fn workspace_templates_require_unique_bounded_profiles() {
        let mut settings = AppSettings::default();
        settings.workspace_templates.push(WorkspaceTemplate {
            id: "project".into(),
            label: "Project".into(),
            project_directory: PathBuf::from("/tmp"),
            profiles: vec!["default".into(), "task:build".into()],
        });
        settings
            .validate()
            .expect("workspace template should be valid");

        settings.workspace_templates[0]
            .profiles
            .push("default".into());
        assert!(settings.validate().is_err());
    }

    #[test]
    fn named_workspaces_validate_storage_safe_unique_ids() {
        let mut settings = AppSettings::default();
        settings.named_workspaces.push(NamedWorkspace {
            id: "project-main".into(),
            label: "Project Main".into(),
            last_opened_ms: 42,
        });
        settings
            .validate()
            .expect("named workspace should be valid");

        settings.named_workspaces.push(NamedWorkspace {
            id: "../escape".into(),
            label: "Unsafe".into(),
            last_opened_ms: 0,
        });
        assert!(settings.validate().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn named_workspaces_reject_device_names_and_case_collisions() {
        let mut settings = AppSettings::default();
        for id in ["CON", "nul", "Com1", "LPT9"] {
            settings.named_workspaces = vec![NamedWorkspace {
                id: id.into(),
                label: "Project".into(),
                last_opened_ms: 0,
            }];
            assert!(settings.validate().is_err(), "reserved id: {id}");
        }
        settings.named_workspaces = ["Project", "project"]
            .into_iter()
            .map(|id| NamedWorkspace {
                id: id.into(),
                label: "Project".into(),
                last_opened_ms: 0,
            })
            .collect();
        assert!(
            settings.validate().is_err(),
            "case-insensitive filesystem collision"
        );
    }

    #[test]
    fn ssh_operational_options_are_explicit_validated_arguments() {
        let mut profile = SshProfile {
            id: "ops".into(),
            label: "Operations".into(),
            host: "example.test".into(),
            user: Some("deploy".into()),
            port: 22,
            identity_file: None,
            use_ssh_config: false,
            inherit_ssh_port: false,
            icon: None,
            color: None,
            notifications: false,
            reconnect_policy: ReconnectPolicy::OnFailure,
            reconnect_delay_ms: 1_000,
            reconnect_max_attempts: 3,
            keepalive_seconds: 30,
            connect_on_startup: false,
            remote_working_directory: Some("/srv/project's files".into()),
            port_forwards: vec![SshPortForward {
                direction: PortForwardDirection::Local,
                bind_host: "127.0.0.1".into(),
                bind_port: 8080,
                target_host: "::1".into(),
                target_port: 80,
            }],
        };
        profile.validate().expect("SSH profile should be valid");
        let arguments = profile.command_args();
        assert!(arguments.windows(2).any(|pair| pair == ["-t", "--"]));
        for args in [profile.sftp_command_args(), profile.native_sftp_args()] {
            assert!(
                !args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "-t" | "-L" | "-R"))
            );
        }
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["-o", "ServerAliveInterval=30"])
        );
        assert!(
            arguments
                .windows(2)
                .any(|pair| pair == ["-L", "127.0.0.1:8080:[::1]:80"])
        );
        assert!(
            arguments
                .last()
                .is_some_and(|argument| argument.contains("'\\''"))
        );

        profile.port_forwards.push(profile.port_forwards[0].clone());
        assert!(profile.validate().is_err());
    }

    #[test]
    fn partial_keymap_merges_defaults_and_supports_explicit_unbinding() {
        let directory =
            std::env::temp_dir().join(format!("muxt-partial-settings-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let path = directory.join("settings.json");
        fs::write(
            &path,
            r#"{
                "version": 1,
                "autosave_delay_ms": 500,
                "keymap": { "terminal.new": "" },
                "ssh_profiles": []
            }"#,
        )
        .expect("partial settings are written");

        let settings = AppSettings::load_or_create(&path).expect("settings load");
        assert_eq!(settings.binding_for(WorkspaceCommand::NewTerminal), None);
        assert!(settings.binding_for(WorkspaceCommand::Search).is_some());
        assert_eq!(settings.terminal_font_size, 14);
        assert!(settings.confirm_close_running);

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn platform_keymap_overrides_global_bindings_and_formats_chords() {
        let directory =
            std::env::temp_dir().join(format!("muxt-platform-keymap-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("test directory is created");
        let path = directory.join("settings.json");
        let mut value =
            serde_json::to_value(AppSettings::default()).expect("default settings serialize");
        value[platform_keymap_field()] = serde_json::json!({
            "terminal.new": "ctrl-k ctrl-t"
        });
        fs::write(
            &path,
            serde_json::to_vec_pretty(&value).expect("settings serialize"),
        )
        .expect("settings are written");

        let settings = AppSettings::load_or_create(&path).expect("settings load");
        assert_eq!(
            settings.binding_for(WorkspaceCommand::NewTerminal),
            Some("ctrl-k ctrl-t")
        );
        assert!(
            settings
                .display_binding_for(WorkspaceCommand::NewTerminal)
                .is_some_and(|binding| binding.contains(", "))
        );

        let mut imported =
            AppSettings::import_json(&settings.export_json().expect("export keymap"))
                .expect("import keymap");
        let original = imported.keymap[WorkspaceCommand::NewTerminal.id()].clone();
        assert_eq!(value["keymap"]["terminal.new"], original);
        imported.set_binding(WorkspaceCommand::NewTerminal, "ctrl-k ctrl-n".into());
        let export: serde_json::Value =
            serde_json::from_str(&imported.export_json().expect("export edited keymap"))
                .expect("parse exported keymap");
        assert_eq!(export["keymap"]["terminal.new"], original);
        assert_eq!(
            export[platform_keymap_field()]["terminal.new"],
            "ctrl-k ctrl-n"
        );

        fs::remove_dir_all(directory).expect("test directory is removed");
    }

    #[test]
    fn reserved_operating_system_shortcuts_are_rejected() {
        assert!(reserved_shortcut_conflict(
            WorkspaceCommand::NewTerminal.id(),
            "cmd-q",
            KeymapPlatform::Macos
        ));
        assert!(!reserved_shortcut_conflict(
            WorkspaceCommand::Quit.id(),
            "cmd-q",
            KeymapPlatform::Macos
        ));
        assert!(reserved_shortcut_conflict(
            WorkspaceCommand::NewTerminal.id(),
            "alt-f4",
            KeymapPlatform::Windows
        ));
    }

    #[test]
    fn ssh_config_discovery_follows_includes_and_avoids_cycles() {
        let directory =
            std::env::temp_dir().join(format!("muxt-ssh-include-test-{}", std::process::id()));
        let config_directory = directory.join("conf.d");
        fs::create_dir_all(&config_directory).expect("config directory is created");
        let root = directory.join("config");
        let included = config_directory.join("work.conf");
        fs::write(
            &root,
            "Include conf.d/*.conf\nHost local\n  HostName localhost\n",
        )
        .expect("root config is written");
        fs::write(
            &included,
            "Include ../config\nHost production\n  HostName prod.example.test\n  User deploy\n",
        )
        .expect("included config is written");

        let profiles = discover_ssh_profiles(&root).expect("includes are discovered");
        assert!(profiles.iter().any(|profile| profile.id == "local"));
        assert!(profiles.iter().any(|profile| {
            profile.id == "production" && profile.destination() == "deploy@prod.example.test"
        }));

        fs::remove_dir_all(directory).expect("test directory is removed");
    }
}
