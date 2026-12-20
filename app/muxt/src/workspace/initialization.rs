//! Workspace construction, event subscriptions, and input controls.
use super::dispatch::command_palette_items;
use super::panes::terminal_title;
use super::workspace_storage::{
    acquire_workspace_lock, configured_startup_directory, platform_state_directory,
    read_workspace_snapshot_from, settings_path, write_workspace_snapshot_to,
};
use super::*;
use crate::commands::{
    NavigatorQueryChanged, RemoteQueryChanged, RenameQueryChanged, SearchQueryChanged,
    SettingsQueryChanged, SftpQueryChanged, WorkspaceNameChanged,
};

impl TerminalWorkspace {
    pub(super) fn new(
        settings: AppSettings,
        settings_warning: Option<String>,
        snapshot_path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::initialize(settings, settings_warning, snapshot_path, None, cx)
    }

    pub(super) fn initialize(
        settings: AppSettings,
        settings_warning: Option<String>,
        snapshot_path: PathBuf,
        project: Option<(&Path, &[String])>,
        cx: &mut Context<Self>,
    ) -> Self {
        let shell_profiles = discover_shell_profiles();
        let ssh_profiles = settings.merged_ssh_profiles();
        let (workspace_lock, lock_warning) = acquire_workspace_lock(&snapshot_path)
            .map(|file| (Some(file), None))
            .unwrap_or_else(|error| {
                (
                    None,
                    Some(format!("Workspace persistence is read-only: {error}")),
                )
            });
        let (output_events, output_receiver) = async_channel::bounded(1);
        let palette_items = command_palette_items(
            &settings,
            &ssh_profiles,
            CommandAvailability {
                has_pane: true,
                has_session: true,
                can_persist: workspace_lock.is_some(),
                has_saved_workspace: snapshot_path.is_file(),
                tab_count: 1,
                ..CommandAvailability::default()
            },
        );
        let command_palette = cx.new(|cx| {
            CommandPalette::new("muxt-command-palette", cx)
                .autofocus(true)
                .items(palette_items)
                .max_results(24)
                .on_activate(|item, window, cx| {
                    window.dispatch_action(
                        Box::new(InvokeCommand {
                            command: item.id().to_string(),
                        }),
                        cx,
                    );
                })
                .on_dismiss(|window, cx| {
                    window.dispatch_action(Box::new(DismissPalette), cx);
                })
        });
        let search_input = Self::create_search_input(String::new(), cx);
        let rename_input = Self::create_rename_input(String::new(), cx);
        let remote_input =
            Self::create_remote_input(String::new(), "user@host:port", "Remote destination", cx);
        let settings_search_input = Self::create_settings_search_input(String::new(), cx);
        let workspace_name_input = Self::create_workspace_name_input(String::new(), cx);
        let sftp_input = Self::create_sftp_input(String::new(), cx);
        let navigator_input = Self::create_navigator_input(String::new(), cx);
        let first_id = SharedString::from("terminal-1");
        let first_stack = SharedString::from("main");
        let navigator_visible = settings.navigator_visible;
        let navigator_width = settings.navigator_width;
        let terminal_font_size = settings.terminal_font_size;
        let default_profile = settings.default_profile.clone();
        let settings_modified = settings_path()
            .ok()
            .and_then(|path| path.metadata().ok())
            .and_then(|metadata| metadata.modified().ok());
        let (mut diagnostic_logger, logging_warning) =
            match platform_state_directory().and_then(|directory| {
                DiagnosticLogger::new(
                    &directory.join("logs"),
                    settings.diagnostic_log_max_bytes,
                    settings.diagnostic_log_files,
                    settings.debug_logging || settings.performance_tracing_enabled,
                )
            }) {
                Ok(logger) => (Some(logger), None),
                Err(error) => (
                    None,
                    Some(format!("Diagnostic logging is unavailable: {error}")),
                ),
            };
        if let Some(logger) = diagnostic_logger.as_mut() {
            let _ = logger.log(DiagnosticLevel::Info, "application", "Workspace starting");
        }
        let first_title = terminal_title(&default_profile, None, &shell_profiles);
        let mut workspace = Self {
            layout: DockLayout::new(DockNode::Tabs(DockTabs::new(
                first_stack.clone(),
                vec![DockTab::new(
                    first_id.clone(),
                    first_title.clone(),
                    default_profile.clone(),
                )],
            ))),
            panes: Vec::new(),
            active_stack_id: first_stack,
            active_pane_id: first_id,
            shell_profiles,
            ssh_profiles,
            settings,
            command_palette,
            palette_open: false,
            profile_dialog: None,
            search_input,
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_index: 0,
            search_deadline: None,
            search_cancel: Arc::new(AtomicBool::new(false)),
            search_pending: false,
            search_pane_id: SharedString::default(),
            search_navigation: None,
            search_cache: SearchCacheState::default(),
            search_options: WorkspaceSearchOptions::default(),
            search_error: None,
            command_navigation_index: None,
            rename_input,
            rename_open: false,
            rename_value: String::new(),
            remote_input,
            remote_value: String::new(),
            remote_protocol: None,
            settings_search_input,
            settings_query: String::new(),
            settings_view: Default::default(),
            workspace_name_input,
            workspace_name_value: String::new(),
            workspace_name_prompt: None,
            sftp_input,
            sftp_value: String::new(),
            sftp_prompt: None,
            autosave_deadline: None,
            next_pane: 2,
            next_stack: 2,
            info_dialog: None,
            settings_error: settings_warning.clone().map(SharedString::from),
            pending_confirmation: None,
            context_menu: None,
            context_menu_focus: cx.focus_handle(),
            toolbar_menu: None,
            #[cfg(target_os = "windows")]
            application_submenu: None,
            toolbar_menu_active: None,
            toolbar_menu_focus: cx.focus_handle(),
            status: SharedString::from(
                settings_warning
                    .clone()
                    .or(lock_warning)
                    .or(logging_warning)
                    .unwrap_or_else(|| "Workspace ready".to_string()),
            ),
            timed_status: SharedString::default(),
            status_deadline: None,
            output_events,
            navigator_visible,
            navigator_width,
            navigator_input,
            navigator_query: String::new(),
            navigator_collapsed: false,
            navigator_drag_pane: None,
            pane_zoomed: false,
            terminal_font_size,
            window_snapshot: None,
            closed_tabs: VecDeque::with_capacity(20),
            workspace_lock,
            snapshot_path,
            focus_subscriptions: HashMap::new(),
            focused_pane_id: None,
            blink_visible: true,
            last_blink: Instant::now(),
            hovered_link: None,
            menu_availability: CommandAvailability::default(),
            diagnostic_logger,
            settings_modified,
            settings_check_deadline: Instant::now() + Duration::from_secs(1),
            sftp_browser: None,
            sftp_focus: cx.focus_handle(),
            sftp_ui: sftp_ui::SftpUi::new(cx),
            local_ui: local_ui::LocalUi::new(cx),
            sftp_request_sequence: 0,
            sftp_request_cancel: Arc::new(AtomicBool::new(false)),
            sftp_cancellations: HashMap::new(),
            sftp_download_destinations: HashMap::new(),
            sftp_browser_generation: 0,
            workspace_drag_id: NEXT_WORKSPACE_DRAG_ID.fetch_add(1, Ordering::Relaxed),
        };
        let current = cx.entity();
        WORKSPACE_REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            registry.retain(|workspace| workspace.upgrade().is_some());
            if !registry.iter().any(|workspace| {
                workspace
                    .upgrade()
                    .is_some_and(|workspace| workspace.entity_id() == current.entity_id())
            }) {
                registry.push(current.downgrade());
            }
        });
        let restored_snapshot = workspace.snapshot_path.exists()
            || workspace
                .snapshot_path
                .with_extension("json.backup")
                .exists();
        if let Some((directory, profiles)) = project {
            workspace.configure_project(directory, profiles, cx);
        } else if restored_snapshot {
            match read_workspace_snapshot_from(&workspace.snapshot_path)
                .and_then(|snapshot| workspace.restore_snapshot(snapshot, cx))
            {
                Ok(()) => {
                    workspace.status = SharedString::from("Restored the previous workspace");
                }
                Err(error) => {
                    // Preserve recoverable user data; closing saves this fallback independently.
                    workspace.workspace_lock = None;
                    workspace.status = SharedString::from(format!(
                        "Started a read-only recovery workspace because restore failed: {error}"
                    ));
                    workspace.log_diagnostic(
                        DiagnosticLevel::Warning,
                        "workspace",
                        &format!("Workspace restore failed: {error}"),
                    );
                }
            }
        }
        // Do not run a placeholder shell (or its startup scripts) before
        // restoring a saved layout or starting a project.
        if workspace.panes.is_empty() {
            let settings = &workspace.settings;
            workspace.panes.push(Self::create_pane(
                workspace.active_pane_id.clone(),
                first_title,
                default_profile,
                configured_startup_directory(settings),
                PaneServices {
                    shell_profiles: &workspace.shell_profiles,
                    ssh_profiles: &workspace.ssh_profiles,
                    task_profiles: &settings.task_profiles,
                    shell_arguments: &settings.shell_arguments,
                    shell_environment: &settings.shell_environment,
                    login_shell: settings.login_shell,
                    output_events: &workspace.output_events,
                    scrollback_lines: settings.scrollback_lines,
                    ambiguous_width_is_wide: settings.ambiguous_width == 2,
                },
                cx,
            ));
        }
        if project.is_none() && !restored_snapshot {
            let startup_profiles = workspace
                .ssh_profiles
                .iter()
                .filter(|profile| profile.connect_on_startup)
                .map(|profile| profile.id.clone())
                .collect::<Vec<_>>();
            for profile_id in startup_profiles {
                workspace.open_remote(&profile_id, false, cx);
            }
        }
        if let Some(warning) = settings_warning.as_deref() {
            workspace.log_diagnostic(DiagnosticLevel::Warning, "settings", warning);
        }
        cx.on_app_quit(|this, _| {
            if this.workspace_lock.is_some() {
                let _ = write_workspace_snapshot_to(&this.snapshot_path, &this.snapshot());
            }
            async {}
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while output_receiver.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.refresh_output(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this.update(cx, |this, cx| this.refresh_output(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        workspace
    }

    pub(super) fn create_search_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("terminal-history-search", cx)
                .placeholder("Search terminal history")
                .accessible_label("Terminal history search")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SearchQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    pub(super) fn create_rename_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("terminal-tab-rename", cx)
                .placeholder("Tab name")
                .accessible_label("New terminal tab name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(RenameQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    pub(super) fn create_remote_input(
        value: String,
        placeholder: &'static str,
        accessible_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("remote-quick-connect", cx)
                .placeholder(placeholder)
                .accessible_label(accessible_label)
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(RemoteQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    pub(super) fn create_settings_search_input(
        value: String,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("settings-search", cx)
                .placeholder("Search settings")
                .accessible_label("Search settings")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SettingsQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    pub(super) fn create_workspace_name_input(
        value: String,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("workspace-name", cx)
                .placeholder("Workspace name")
                .accessible_label("Workspace name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(WorkspaceNameChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    pub(super) fn create_sftp_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("sftp-name", cx)
                .placeholder("Name")
                .accessible_label("File or folder name")
                .size(ComponentSize::Small)
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(SftpQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }

    fn create_navigator_input(value: String, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::search("session-navigator-filter", cx)
                .placeholder("Filter sessions")
                .accessible_label("Filter workspaces and sessions")
                .full_width(true)
                .value(value)
                .on_change(|query, window, cx| {
                    window.dispatch_action(
                        Box::new(NavigatorQueryChanged {
                            query: query.to_string(),
                        }),
                        cx,
                    );
                })
        })
    }
}

impl Drop for TerminalWorkspace {
    fn drop(&mut self) {
        self.search_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel.store(true, Ordering::Release);
        if self.workspace_lock.is_some()
            && let Err(error) = write_workspace_snapshot_to(&self.snapshot_path, &self.snapshot())
        {
            self.log_diagnostic(
                DiagnosticLevel::Error,
                "workspace.shutdown",
                &error.to_string(),
            );
        }
        for cancellation in self.sftp_cancellations.values() {
            cancellation.store(true, Ordering::Release);
        }
    }
}
