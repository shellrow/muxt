//! Project windows, workspace templates, and named workspace management.
use super::panes::terminal_title;
use super::windows::{initial_window_bounds, install_window_close_handler};
use super::workspace_storage::{
    acquire_workspace_lock, available_workspace_path, create_workspace_snapshot,
    decode_workspace_snapshot, independent_window_snapshot_path, named_workspace_snapshot_path,
    read_workspace_snapshot_from, resolve_project_directory_path, settings_path, unix_timestamp_ms,
    validate_workspace_snapshot, write_workspace_snapshot_to,
};
use super::*;
use gpui::WindowOptions;
use guic::prelude::Root;

impl TerminalWorkspace {
    pub(super) fn launch_workspace_template(&mut self, template_id: &str, cx: &mut Context<Self>) {
        let Some(template) = self
            .settings
            .workspace_templates
            .iter()
            .find(|template| template.id == template_id)
            .cloned()
        else {
            self.status =
                SharedString::from(format!("Workspace template not found: {template_id}"));
            cx.notify();
            return;
        };
        let directory = match resolve_project_directory_path(&template.project_directory) {
            Ok(directory) => directory,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not launch workspace template {}: {error}",
                    template.label
                ));
                cx.notify();
                return;
            }
        };
        self.open_project_window(directory, template.profiles, Some(template.label), cx);
    }

    pub(super) fn open_project_window(
        &mut self,
        directory: PathBuf,
        profiles: Vec<String>,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if cx
            .default_global::<WorkspaceRegistry>()
            .0
            .iter()
            .filter(|entry| entry.upgrade().is_some())
            .count()
            >= 4
        {
            self.status = "Window limit: close a window before opening another (4 maximum)".into();
            cx.notify();
            return;
        }

        let settings = self.settings.clone();
        let snapshot_path = match independent_window_snapshot_path() {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not allocate project workspace storage: {error}"
                ));
                cx.notify();
                return;
            }
        };
        let title = label.unwrap_or_else(|| {
            directory
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map_or_else(|| "Project".to_string(), str::to_string)
        });
        let window_title = format!("{title} — Muxt");
        let options = WindowOptions {
            window_min_size: Some(size(px(320.), px(240.))),
            window_bounds: Some(initial_window_bounds(1120., 720., cx)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(window_title.into()),
                appears_transparent: cfg!(target_os = "windows"),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            let app = cx.new(|cx| {
                TerminalWorkspace::initialize(
                    settings,
                    None,
                    snapshot_path,
                    Some((&directory, &profiles)),
                    cx,
                )
            });
            if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
                window.on_next_frame(move |window, cx| window.focus(&focus, cx));
            }
            install_window_close_handler(&app, window, cx);
            cx.new(|cx| Root::new(app, window, cx))
        }) {
            Ok(_) => self.status = SharedString::from(format!("Opened project {title}")),
            Err(error) => {
                self.status = SharedString::from(format!("Could not open project window: {error}"));
            }
        }
        cx.notify();
    }

    pub(super) fn configure_project(
        &mut self,
        directory: &Path,
        configured_profiles: &[String],
        cx: &mut Context<Self>,
    ) {
        if configured_profiles.len() > 16 {
            self.status = "Project exceeds the 16-pane limit".into();
            cx.notify();
            return;
        }

        let profiles = if configured_profiles.is_empty() {
            vec![self.settings.default_profile.clone()]
        } else {
            configured_profiles.to_vec()
        };
        debug_assert!(self.panes.is_empty());
        let mut tabs = Vec::with_capacity(profiles.len());
        for (offset, profile) in profiles.iter().enumerate() {
            let index = offset + 1;
            let id = SharedString::from(format!("terminal-{index}"));
            let title = terminal_title(profile, Some(index), &self.shell_profiles);
            let pane = Self::create_pane(
                id.clone(),
                title.clone(),
                profile.clone(),
                Some(directory.to_path_buf()),
                PaneServices {
                    shell_profiles: &self.shell_profiles,
                    ssh_profiles: &self.ssh_profiles,
                    task_profiles: &self.settings.task_profiles,
                    shell_arguments: &self.settings.shell_arguments,
                    shell_environment: &self.settings.shell_environment,
                    login_shell: self.settings.login_shell,
                    output_events: &self.output_events,
                    scrollback_lines: self.settings.scrollback_lines,
                    ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
                },
                cx,
            );
            tabs.push(DockTab::new(id, title, profile.clone()));
            self.panes.push(pane);
        }
        let stack_id = SharedString::from("main");
        self.layout = DockLayout::new(DockNode::Tabs(DockTabs::new(stack_id.clone(), tabs)));
        self.active_stack_id = stack_id;
        self.active_pane_id = SharedString::from("terminal-1");
        self.next_pane = profiles.len() + 1;
        self.next_stack = 2;
        self.status = SharedString::from(format!("Project workspace: {}", directory.display()));
        self.mark_structure_changed();
    }

    pub(super) fn show_workspace_name_prompt(
        &mut self,
        prompt: WorkspaceNamePrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_name_value = if prompt == WorkspaceNamePrompt::Rename {
            self.active_named_workspace()
                .map_or_else(String::new, |workspace| workspace.label.clone())
        } else {
            String::new()
        };
        self.workspace_name_input =
            Self::create_workspace_name_input(self.workspace_name_value.clone(), cx);
        self.workspace_name_prompt = Some(prompt);
        cx.notify();
        self.workspace_name_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub(super) fn active_named_workspace(&self) -> Option<&NamedWorkspace> {
        self.settings.named_workspaces.iter().find(|workspace| {
            named_workspace_snapshot_path(&workspace.id)
                .is_ok_and(|path| path == self.snapshot_path)
        })
    }

    pub(super) fn commit_workspace_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.workspace_name_prompt else {
            return;
        };
        let label = self.workspace_name_value.trim();
        if label.is_empty() || label.chars().count() > 128 || label.chars().any(char::is_control) {
            self.status =
                SharedString::from("Workspace name must contain 1-128 printable characters");
            cx.notify();
            return;
        }
        match prompt {
            WorkspaceNamePrompt::Create => self.create_named_workspace(label.to_string(), cx),
            WorkspaceNamePrompt::Rename => {
                self.rename_named_workspace(label.to_string());
                self.persist_settings();
            }
        }
        self.workspace_name_prompt = None;
        self.refresh_application_menus(cx);
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn create_named_workspace(&mut self, label: String, cx: &mut Context<Self>) {
        match self.register_workspace(&label, &self.snapshot()) {
            Ok(()) => self.status = SharedString::from(format!("Created workspace {label}")),
            Err(error) => {
                self.status = SharedString::from(format!("Could not create workspace: {error:#}"))
            }
        }
        cx.notify();
    }

    pub(super) fn register_workspace(
        &mut self,
        label: &str,
        snapshot: &TerminalWorkspaceSnapshot,
    ) -> anyhow::Result<()> {
        let mut settings = self.settings.clone();
        let (id, path) = available_workspace_path(label, &settings.named_workspaces)?;
        settings.named_workspaces.push(NamedWorkspace {
            id,
            label: label.to_owned(),
            last_opened_ms: unix_timestamp_ms(),
        });
        settings.validate()?;
        let index = settings_path()?;
        if self.workspace_lock.is_some() {
            write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())?;
        }
        let lock = create_workspace_snapshot(&path, snapshot)?;
        if let Err(error) = settings.write(&index) {
            // A directory sync failure may occur after either rename. Preserve the file.
            anyhow::bail!(
                "could not update settings: {error}. Snapshot retained at {}",
                path.display()
            );
        }
        self.settings = settings;
        self.settings_modified = index.metadata().and_then(|m| m.modified()).ok();
        self.workspace_lock = Some(lock);
        self.snapshot_path = path;
        self.autosave_deadline = None;
        Ok(())
    }

    fn rename_named_workspace(&mut self, label: String) {
        let Some(id) = self
            .active_named_workspace()
            .map(|workspace| workspace.id.clone())
        else {
            self.status = SharedString::from("The active window is not a named workspace");
            return;
        };
        if let Some(workspace) = self
            .settings
            .named_workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
        {
            workspace.label = label.clone();
            self.status = SharedString::from(format!("Renamed workspace to {label}"));
        }
    }

    pub(super) fn duplicate_named_workspace(&mut self, cx: &mut Context<Self>) {
        let label = self.active_named_workspace().map_or_else(
            || "Workspace Copy".to_string(),
            |workspace| format!("{} Copy", workspace.label),
        );
        self.create_named_workspace(label, cx);
        self.refresh_application_menus(cx);
    }

    pub(super) fn switch_named_workspace(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        let Some(label) = self
            .settings
            .named_workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
            .map(|workspace| workspace.label.clone())
        else {
            self.status = SharedString::from(format!("Named workspace not found: {workspace_id}"));
            return;
        };
        let path = match named_workspace_snapshot_path(workspace_id) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Could not switch workspace: {error}"));
                return;
            }
        };
        if path == self.snapshot_path {
            self.status = SharedString::from(format!("Workspace {label} is already active"));
            return;
        }
        if self.workspace_lock.is_some()
            && let Err(error) = write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())
        {
            self.status = SharedString::from(format!("Could not save current workspace: {error}"));
            return;
        }
        let lock = match acquire_workspace_lock(&path) {
            Ok(lock) => lock,
            Err(error) => {
                self.status = SharedString::from(format!("Could not switch workspace: {error}"));
                return;
            }
        };
        let snapshot = match read_workspace_snapshot_from(&path) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.status =
                    SharedString::from(format!("Could not read workspace {label}: {error}"));
                return;
            }
        };
        self.workspace_lock = Some(lock);
        self.snapshot_path = path;
        if let Err(error) = self.restore_snapshot(snapshot, cx) {
            self.status =
                SharedString::from(format!("Could not restore workspace {label}: {error}"));
            return;
        }
        if let Some(workspace) = self
            .settings
            .named_workspaces
            .iter_mut()
            .find(|workspace| workspace.id == workspace_id)
        {
            workspace.last_opened_ms = unix_timestamp_ms();
        }
        self.status = SharedString::from(format!("Switched to workspace {label}"));
        self.persist_settings();
        self.refresh_application_menus(cx);
        cx.notify();
    }

    pub(super) fn export_workspace(&mut self, cx: &mut Context<Self>) {
        match serde_json::to_string_pretty(&self.snapshot()) {
            Ok(snapshot) => {
                cx.write_to_clipboard(ClipboardItem::new_string(snapshot));
                self.status = SharedString::from("Copied workspace snapshot");
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace export failed: {error}"));
            }
        }
        cx.notify();
    }

    pub(super) fn import_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(source) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.status = SharedString::from("Workspace import failed: clipboard has no text");
            return;
        };
        if source.len() as u64 > storage::MAX_STATE_BYTES {
            self.status = "Workspace import failed: clipboard exceeds the 8 MiB limit".into();
            cx.notify();
            return;
        }
        let snapshot = serde_json::from_str::<TerminalWorkspaceSnapshot>(&source)
            .map_err(anyhow::Error::from)
            .and_then(|snapshot| {
                validate_workspace_snapshot(&snapshot)?;
                Ok(snapshot)
            });
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.status = SharedString::from(format!("Workspace import failed: {error}"));
                return;
            }
        };
        match self
            .register_workspace("Imported Workspace", &snapshot)
            .and_then(|()| self.restore_snapshot(snapshot, cx))
        {
            Ok(()) => {
                self.status = "Imported workspace".into();
                self.refresh_application_menus(cx);
            }
            Err(error) => {
                self.status = SharedString::from(format!("Workspace import failed: {error:#}"))
            }
        }
        cx.notify();
    }

    pub(super) fn recover_workspace_backup(&mut self, cx: &mut Context<Self>) {
        let backup = self.snapshot_path.with_extension("json.backup");
        match decode_workspace_snapshot(&backup)
            .and_then(|snapshot| self.restore_snapshot(snapshot, cx))
        {
            Ok(()) => {
                self.status = SharedString::from("Recovered workspace from atomic backup");
                self.mark_structure_changed();
            }
            Err(error) => {
                self.status =
                    SharedString::from(format!("Workspace backup recovery failed: {error}"));
            }
        }
        cx.notify();
    }
}
