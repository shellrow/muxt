use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileDialogSource {
    Settings,
    OpenSsh,
    OpenSftp,
}

pub(super) struct ProfileDialog {
    source: ProfileDialogSource,
    filter: Entity<TextInput>,
    editor: Option<ProfileEditor>,
    error: Option<SharedString>,
}

struct ProfileEditor {
    original: Option<SshProfile>,
    name: Entity<TextInput>,
    destination: Entity<TextInput>,
    identity: Entity<TextInput>,
    directory: Entity<TextInput>,
}

impl ProfileDialog {
    fn new(source: ProfileDialogSource, cx: &mut Context<TerminalWorkspace>) -> Self {
        let workspace = cx.entity().downgrade();
        let filter = cx.new(|cx| {
            TextInput::search("remote-profile-filter", cx)
                .placeholder("Filter profiles by name or host")
                .accessible_label("Filter remote profiles")
                .full_width(true)
                .on_change(move |_, _, cx| {
                    let _ = workspace.update(cx, |_, cx| cx.notify());
                })
        });
        Self {
            source,
            filter,
            editor: None,
            error: None,
        }
    }
}

impl TerminalWorkspace {
    pub(super) fn show_remote_profiles(
        &mut self,
        sftp: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.toolbar_menu = None;
        self.search_open = false;
        let source = if sftp {
            ProfileDialogSource::OpenSftp
        } else {
            ProfileDialogSource::OpenSsh
        };
        self.profile_dialog = Some(ProfileDialog::new(source, cx));
        self.focus_profile_dialog(window, cx);
        cx.notify();
    }

    pub(super) fn focus_profile_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.profile_dialog else {
            if self.info_dialog == Some(InfoDialog::Settings) {
                let focus = self.settings_search_input.read(cx).focus_handle(cx);
                window.on_next_frame(move |window, cx| focus.focus(window, cx));
            } else {
                self.focus_active_terminal_next_frame(window, cx);
            }
            return;
        };
        let input = dialog
            .editor
            .as_ref()
            .map_or(&dialog.filter, |editor| &editor.name);
        input.read(cx).focus_handle(cx).focus(window, cx);
        cx.on_next_frame(window, |this, window, cx| {
            if let Some(dialog) = &this.profile_dialog {
                let input = dialog
                    .editor
                    .as_ref()
                    .map_or(&dialog.filter, |editor| &editor.name);
                input.read(cx).focus_handle(cx).focus(window, cx);
            }
        });
    }

    pub(super) fn cancel_profile_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.profile_dialog {
            dialog.error = None;
            if dialog.editor.take().is_none() || dialog.source == ProfileDialogSource::Settings {
                self.profile_dialog = None;
            }
            self.focus_profile_dialog(window, cx);
        }
        cx.notify();
    }

    pub(super) fn edit_remote_profile(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = id.and_then(|id| {
            self.settings
                .ssh_profiles
                .iter()
                .find(|p| p.id == id)
                .cloned()
        });
        if id.is_some()
            && original
                .as_ref()
                .is_none_or(|profile| profile.use_ssh_config)
        {
            self.open_ssh_config(cx);
            return;
        }
        let field = |id, label, value: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextInput::new(id, cx)
                    .accessible_label(label)
                    .full_width(true)
                    .value(value)
            })
        };
        let destination = original.as_ref().map_or_else(String::new, |profile| {
            let host = if profile.host.contains(':') {
                format!("[{}]", profile.host)
            } else {
                profile.host.clone()
            };
            let user = profile
                .user
                .as_ref()
                .map_or_else(String::new, |user| format!("{user}@"));
            let port = if profile.inherit_ssh_port {
                String::new()
            } else {
                format!(":{}", profile.port)
            };
            format!("{user}{host}{port}")
        });
        let editor = ProfileEditor {
            name: field(
                "remote-profile-name",
                "Profile name",
                original
                    .as_ref()
                    .map_or_else(String::new, |p| p.label.clone()),
                cx,
            ),
            destination: field("remote-profile-destination", "Destination", destination, cx),
            identity: field(
                "remote-profile-identity",
                "Identity file",
                original
                    .as_ref()
                    .and_then(|p| p.identity_file.as_ref())
                    .map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
                cx,
            ),
            directory: field(
                "remote-profile-directory",
                "Remote working directory",
                original
                    .as_ref()
                    .and_then(|p| p.remote_working_directory.clone())
                    .unwrap_or_default(),
                cx,
            ),
            original,
        };
        let dialog = self
            .profile_dialog
            .get_or_insert_with(|| ProfileDialog::new(ProfileDialogSource::Settings, cx));
        dialog.editor = Some(editor);
        dialog.error = None;
        self.focus_profile_dialog(window, cx);
        cx.notify();
    }

    fn profile_settings_from_editor(&self, cx: &App) -> anyhow::Result<AppSettings> {
        let editor = self
            .profile_dialog
            .as_ref()
            .and_then(|dialog| dialog.editor.as_ref())
            .ok_or_else(|| anyhow::anyhow!("No profile is being edited"))?;
        let parsed = quick_connect_profile(editor.destination.read(cx).current_value())?;
        let mut profile = editor.original.clone().unwrap_or_else(|| parsed.clone());
        profile.label = editor.name.read(cx).current_value().trim().to_string();
        anyhow::ensure!(
            profile.label.len() <= 256 && !profile.label.chars().any(char::is_control),
            "Profile name must contain at most 256 bytes of printable text"
        );
        profile.host = parsed.host;
        profile.user = parsed.user;
        profile.port = parsed.port;
        profile.inherit_ssh_port = parsed.inherit_ssh_port;
        let identity = editor.identity.read(cx).current_value().trim();
        anyhow::ensure!(
            !identity.chars().any(char::is_control),
            "Identity file contains control characters"
        );
        profile.identity_file = if identity.is_empty() {
            None
        } else if let Some(relative) = identity.strip_prefix("~/") {
            Some(
                platform_home_directory()
                    .ok_or_else(|| anyhow::anyhow!("Home directory is unavailable"))?
                    .join(relative),
            )
        } else {
            Some(PathBuf::from(identity))
        };
        let directory = editor.directory.read(cx).current_value().trim();
        profile.remote_working_directory = (!directory.is_empty()).then(|| directory.to_string());
        let mut settings = self.settings.clone();
        if let Some(original) = &editor.original {
            let stored = settings
                .ssh_profiles
                .iter_mut()
                .find(|p| p.id == original.id)
                .ok_or_else(|| anyhow::anyhow!("This profile was removed while editing"))?;
            anyhow::ensure!(
                stored == original,
                "This profile changed while editing; reopen it before saving"
            );
            *stored = profile;
        } else {
            let base = profile.id.clone();
            let mut suffix = 2;
            while self.ssh_profiles.iter().any(|p| p.id == profile.id) {
                profile.id = format!("{base}-{suffix}");
                suffix += 1;
            }
            settings.ssh_profiles.push(profile);
        }
        settings.validate()?;
        Ok(settings)
    }

    fn write_profile_settings(
        &mut self,
        settings: AppSettings,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        settings.write(path)?;
        self.settings = settings;
        self.ssh_profiles = self.settings.merged_ssh_profiles();
        self.settings_modified = path
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        self.settings_error = None;
        self.refresh_application_menus(cx);
        self.mark_structure_changed();
        Ok(())
    }

    fn save_remote_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .profile_settings_from_editor(cx)
            .and_then(|settings| self.write_profile_settings(settings, &settings_path()?, cx));
        match result {
            Ok(()) => {
                if let Some(dialog) = &mut self.profile_dialog {
                    dialog
                        .filter
                        .update(cx, |filter, cx| filter.set_value("", cx));
                }
                self.status = "Saved remote profile".into();
                self.cancel_profile_dialog(window, cx);
            }
            Err(error) => self.profile_error(format!("Could not save profile: {error}"), cx),
        }
    }

    fn profile_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.status = error.clone().into();
        if let Some(dialog) = &mut self.profile_dialog {
            dialog.error = Some(error.into());
        }
        cx.notify();
    }

    fn settings_without_profile(&self, id: &str) -> anyhow::Result<AppSettings> {
        let mut settings = self.settings.clone();
        anyhow::ensure!(
            settings.ssh_profiles.iter().any(|profile| profile.id == id),
            "Profiles from SSH config must be removed in Open SSH Config"
        );
        settings.ssh_profiles.retain(|profile| profile.id != id);
        settings
            .recent_remote_profiles
            .retain(|recent| recent != id);
        settings.profile_close_confirmation.remove(id);
        Ok(settings)
    }

    pub(super) fn delete_profile(&mut self, id: &str, cx: &mut Context<Self>) {
        let settings = match self.settings_without_profile(id) {
            Ok(settings) => settings,
            Err(error) => {
                self.profile_error(error.to_string(), cx);
                return;
            }
        };
        match settings_path().and_then(|path| self.write_profile_settings(settings, &path, cx)) {
            Ok(()) => {
                self.status = "Deleted remote profile".into();
                if let Some(dialog) = &mut self.profile_dialog {
                    dialog.error = None;
                }
                cx.notify();
            }
            Err(error) => self.profile_error(format!("Could not delete profile: {error}"), cx),
        }
    }

    pub(super) fn render_profile_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = &self.profile_dialog else {
            return div().into_any_element();
        };
        let sftp = state.source == ProfileDialogSource::OpenSftp;
        let protocol = if sftp { "SFTP" } else { "SSH" };
        let scroll_height = (window.viewport_size().height - px(240.0))
            .max(px(80.0))
            .min(px(420.0));
        let content = |show_error: bool| {
            div().flex().flex_col().gap_2().children(
                state
                    .error
                    .as_ref()
                    .filter(|_| show_error)
                    .cloned()
                    .map(Label::new),
            )
        };
        let editor = state.editor.as_ref().map(|editor| {
            let mut content = content(true);
            for (label, input) in [
                ("Profile name", &editor.name),
                (
                    "Destination (user@host or user@host:port)",
                    &editor.destination,
                ),
                ("Identity file (optional)", &editor.identity),
                (
                    "Remote working directory (optional, SSH only)",
                    &editor.directory,
                ),
            ] {
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Label::new(label))
                        .child(input.clone()),
                );
            }
            Dialog::new("remote-profile-editor")
                .open(true)
                .title(if editor.original.is_some() {
                    "Edit Remote Profile"
                } else {
                    "Add Remote Profile"
                })
                .description("Profiles can be used for both SSH and SFTP. Saving does not connect.")
                .autofocus_target(editor.name.read(cx).focus_handle(cx))
                .content(
                    div()
                        .id("remote-profile-editor-scroll")
                        .max_h(scroll_height)
                        .overflow_y_scroll()
                        .child(content),
                )
                .primary_label("Save")
                .secondary_label("Cancel")
                .dismissible(false)
                .on_confirm(cx.listener(|this, _, window, cx| this.save_remote_profile(window, cx)))
                .on_cancel(
                    cx.listener(|this, _, window, cx| this.cancel_profile_dialog(window, cx)),
                )
                .into_any_element()
        });
        if state.source == ProfileDialogSource::Settings {
            return editor.unwrap_or_else(|| gpui::Empty.into_any_element());
        }
        let mut content = content(editor.is_none());
        let query = state.filter.read(cx).current_value().trim().to_lowercase();
        let mut list = div()
            .id("remote-profile-list")
            .debug_selector(|| "remote-profile-list".into())
            .max_h(scroll_height)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        let mut count = 0;
        for profile in &self.ssh_profiles {
            if !format!(
                "{} {} {}",
                profile.label,
                profile.host,
                profile.destination()
            )
            .to_lowercase()
            .contains(&query)
            {
                continue;
            }
            count += 1;
            let id = profile.id.clone();
            let edit_id = id.clone();
            let delete_id = id.clone();
            let managed = self
                .settings
                .ssh_profiles
                .iter()
                .any(|stored| stored.id == id);
            let mut actions = div().flex().flex_wrap().gap_1().child(
                Button::new(format!("Connect {protocol}"))
                    .id(format!("remote-profile-connect-{id}"))
                    .primary()
                    .size(ComponentSize::Small)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.profile_dialog = None;
                        this.info_dialog = None;
                        if sftp {
                            this.open_sftp_browser(&id, cx);
                        } else {
                            this.open_remote(&id, false, cx);
                        }
                        this.focus_active_terminal_next_frame(window, cx);
                        cx.notify();
                    })),
            );
            if managed && !profile.use_ssh_config {
                actions = actions.child(
                    Button::new("Edit")
                        .id(format!("remote-profile-edit-{edit_id}"))
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_remote_profile(Some(&edit_id), window, cx)
                        })),
                );
            } else {
                actions = actions.child(
                    Button::new("Open SSH Config")
                        .id(format!("remote-profile-config-{edit_id}"))
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| this.open_ssh_config(cx))),
                );
            }
            if managed {
                actions = actions.child(
                    Button::new("Delete")
                        .id(format!("remote-profile-delete-{delete_id}"))
                        .danger()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pending_confirmation =
                                Some(PendingConfirmation::DeleteProfile(delete_id.clone()));
                            cx.notify();
                        })),
                );
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Label::new(profile.label.clone()))
                    .child(
                        Label::new(format!(
                            "{} · {}{}",
                            profile.destination(),
                            profile.port,
                            if managed { "" } else { " · From SSH config" }
                        ))
                        .muted(true),
                    )
                    .child(actions),
            );
        }
        if count == 0 {
            list = list.child(Label::new(if self.ssh_profiles.is_empty() {
                "No profiles yet. Add a profile to get started."
            } else {
                "No matching profiles."
            }));
        }
        content = content.child(state.filter.clone()).child(list);
        let picker = Dialog::new("remote-profile-picker")
            .open(true)
            .title(format!("Open {protocol}"))
            .description(format!(
                "Choose a profile to connect with {protocol}, or manage your saved profiles."
            ))
            .autofocus_target(state.filter.read(cx).focus_handle(cx))
            .content(content)
            .primary_label("Add Profile")
            .secondary_label("Close")
            .on_confirm(
                cx.listener(|this, _, window, cx| this.edit_remote_profile(None, window, cx)),
            )
            .on_cancel(cx.listener(|this, _, window, cx| this.cancel_profile_dialog(window, cx)));
        div()
            .absolute()
            .inset_0()
            .child(picker)
            .children(editor)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn profile_picker_opens_from_menu_and_palette_and_filters_only_profiles(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("profile fixture");
        let profiles = ["first.example", "second.example"]
            .map(|host| quick_connect_profile(host).expect("profile"));
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-profile-test-shell".into(),
                    ssh_profiles: profiles.to_vec(),
                    ..Default::default()
                },
                None,
                fixture.path().join("workspace.json"),
                cx,
            )
        });
        cx.simulate_resize(size(px(800.0), px(600.0)));
        for (command, sftp) in [
            (WorkspaceCommand::OpenSsh, false),
            (WorkspaceCommand::OpenSftp, true),
        ] {
            workspace.update(cx, |this, _| this.ssh_profiles = profiles.to_vec());
            cx.update(|window, cx| {
                workspace.update(cx, |this, cx| {
                    this.execute_command(command.id(), window, cx)
                })
            });
            workspace.update(cx, |this, _| {
                assert!(!this.palette_open);
                assert_eq!(
                    this.profile_dialog.as_ref().expect("picker").source
                        == ProfileDialogSource::OpenSftp,
                    sftp
                );
            });
            assert!(cx.debug_bounds("remote-profile-list").is_some());
            assert!(cx.debug_bounds("workspace-command-palette-card").is_none());
            let first_selector = "guic-button-remote-profile-connect-quick-first.example-config";
            let second_selector = "guic-button-remote-profile-connect-quick-second.example-config";
            assert!(cx.debug_bounds(first_selector).is_some());
            let input = cx
                .debug_bounds("guic-text-input-remote-profile-filter")
                .expect("filter");
            cx.simulate_click(input.center(), Modifiers::none());
            cx.simulate_input("second");
            assert!(cx.debug_bounds(first_selector).is_none());
            assert!(cx.debug_bounds(second_selector).is_some());
            cx.simulate_keystrokes("escape");
            workspace.update(cx, |this, _| assert!(this.profile_dialog.is_none()));
            cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
            cx.simulate_input(command.title());
            cx.simulate_keystrokes("enter");
            workspace.update(cx, |this, _| {
                assert!(!this.palette_open);
                assert_eq!(
                    this.profile_dialog
                        .as_ref()
                        .expect("picker from palette")
                        .source
                        == ProfileDialogSource::OpenSftp,
                    sftp
                );
            });
            cx.simulate_keystrokes("escape");
            workspace.update(cx, |this, _| assert!(this.profile_dialog.is_none()));
        }
        workspace.update(cx, |this, _| {
            this.settings.ssh_profiles.clear();
            this.ssh_profiles.clear();
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.execute_command(WorkspaceCommand::OpenSsh.id(), window, cx)
            })
        });
        let add = cx
            .debug_bounds("guic-button-Add Profile")
            .expect("empty picker allows adding");
        cx.simulate_click(add.center(), Modifiers::none());
        assert!(
            cx.debug_bounds("guic-text-input-remote-profile-destination")
                .is_some()
        );
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |this, _| {
            assert!(
                this.profile_dialog
                    .as_ref()
                    .expect("picker")
                    .editor
                    .is_none()
            )
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.show_palette(window, cx)));
        cx.simulate_input("Split Right");
        cx.simulate_keystrokes("enter");
        workspace.update(cx, |this, _| {
            assert!(!this.palette_open);
            assert_eq!(this.panes.len(), 2);
            this.terminate_all_sessions();
        });
    }

    #[gpui::test]
    fn profile_editor_persists_changes_without_connecting_and_preserves_settings_on_failure(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("profile fixture");
        let path = fixture.path().join("settings.json");
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-profile-test-shell".into(),
                    ..Default::default()
                },
                None,
                fixture.path().join("workspace.json"),
                cx,
            )
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.show_remote_profiles(false, window, cx);
                this.edit_remote_profile(None, window, cx);
            })
        });
        workspace.update(cx, |this, cx| {
            assert!(this.profile_settings_from_editor(cx).is_err());
            let editor = this
                .profile_dialog
                .as_ref()
                .expect("dialog")
                .editor
                .as_ref()
                .expect("editor");
            editor
                .name
                .update(cx, |input, cx| input.set_value("Development", cx));
            editor
                .destination
                .update(cx, |input, cx| input.set_value("alice@[::1]:2222", cx));
            editor
                .identity
                .update(cx, |input, cx| input.set_value("/tmp/test key", cx));
            editor
                .directory
                .update(cx, |input, cx| input.set_value("/srv/project", cx));
            let mut settings = this.profile_settings_from_editor(cx).expect("valid form");
            settings.ssh_profiles[0].keepalive_seconds = 30;
            settings.ssh_profiles[0].reconnect_policy = ReconnectPolicy::OnFailure;
            this.write_profile_settings(settings, &path, cx)
                .expect("persist profile");
            assert_eq!(this.panes.len(), 1);
            assert!(this.sftp_browser.is_none());
        });
        let saved = AppSettings::load_or_create(&path).expect("saved settings");
        let profile = &saved.ssh_profiles[0];
        assert_eq!((profile.host.as_str(), profile.port), ("::1", 2222));
        assert_eq!(profile.user.as_deref(), Some("alice"));
        assert_eq!(
            profile.identity_file.as_deref(),
            Some(std::path::Path::new("/tmp/test key"))
        );
        assert_eq!(
            profile.remote_working_directory.as_deref(),
            Some("/srv/project")
        );
        let id = profile.id.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.edit_remote_profile(Some(&id), window, cx)
            })
        });
        workspace.update(cx, |this, cx| {
            let editor = this
                .profile_dialog
                .as_ref()
                .expect("dialog")
                .editor
                .as_ref()
                .expect("editor");
            editor
                .name
                .update(cx, |input, cx| input.set_value("Renamed", cx));
            editor
                .destination
                .update(cx, |input, cx| input.set_value("bob@new.example", cx));
            let settings = this
                .profile_settings_from_editor(cx)
                .expect("edited profile");
            assert_eq!(settings.ssh_profiles[0].id, id);
            assert_eq!(settings.ssh_profiles[0].keepalive_seconds, 30);
            assert_eq!(
                settings.ssh_profiles[0].reconnect_policy,
                ReconnectPolicy::OnFailure
            );
            assert!(settings.ssh_profiles[0].inherit_ssh_port);
            let blocked = fixture.path().join("not-a-directory");
            fs::write(&blocked, "occupied").expect("block save path");
            assert!(
                this.write_profile_settings(settings.clone(), &blocked.join("settings.json"), cx)
                    .is_err()
            );
            assert_eq!(this.settings.ssh_profiles[0].label, "Development");
            this.write_profile_settings(settings, &path, cx)
                .expect("persist edit");
            assert_eq!(this.settings.ssh_profiles[0].label, "Renamed");
            this.settings.recent_remote_profiles.push(id.clone());
            this.settings
                .profile_close_confirmation
                .insert(id.clone(), true);
            let settings = this
                .settings_without_profile(&id)
                .expect("delete candidate");
            assert!(!settings.recent_remote_profiles.contains(&id));
            assert!(!settings.profile_close_confirmation.contains_key(&id));
            this.write_profile_settings(settings, &path, cx)
                .expect("persist deletion");
            assert!(this.settings.ssh_profiles.is_empty());
            assert_eq!(this.panes.len(), 1);
        });
        assert!(
            AppSettings::load_or_create(&path)
                .expect("reload deletion")
                .ssh_profiles
                .is_empty()
        );
    }

    #[gpui::test]
    fn profile_management_cancels_edits_and_deletion_and_keeps_ssh_config_read_only(
        cx: &mut TestAppContext,
    ) {
        cx.update(guic::init);
        let fixture = tempfile::tempdir().expect("profile fixture");
        let mut managed = quick_connect_profile("managed.example").expect("profile");
        managed.id = "managed".into();
        let mut discovered = quick_connect_profile("config.example").expect("profile");
        discovered.id = "discovered".into();
        discovered.use_ssh_config = true;
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-profile-test-shell".into(),
                    ssh_profiles: vec![managed.clone()],
                    ..Default::default()
                },
                None,
                fixture.path().join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, _| {
            this.ssh_profiles = vec![managed.clone(), discovered]
        });
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.show_remote_profiles(true, window, cx))
        });
        assert!(
            cx.debug_bounds("guic-button-remote-profile-edit-managed")
                .is_some()
        );
        assert!(
            cx.debug_bounds("guic-button-remote-profile-config-discovered")
                .is_some()
        );
        assert!(
            cx.debug_bounds("guic-button-remote-profile-edit-discovered")
                .is_none()
        );
        assert!(
            cx.debug_bounds("guic-button-remote-profile-delete-discovered")
                .is_none()
        );
        let delete = cx
            .debug_bounds("guic-button-remote-profile-delete-managed")
            .expect("delete");
        cx.simulate_click(delete.center(), Modifiers::none());
        workspace.update(cx, |this, _| {
            assert!(matches!(this.pending_confirmation.as_ref(), Some(PendingConfirmation::DeleteProfile(id)) if id == "managed"));
            assert_eq!(this.settings.ssh_profiles, vec![managed.clone()]);
        });
        let cancel = cx
            .debug_bounds("guic-button-Cancel")
            .expect("cancel deletion");
        cx.simulate_click(cancel.center(), Modifiers::none());
        workspace.update(cx, |this, _| {
            assert!(this.pending_confirmation.is_none());
            assert_eq!(this.settings.ssh_profiles, vec![managed.clone()]);
        });
        let edit = cx
            .debug_bounds("guic-button-remote-profile-edit-managed")
            .expect("edit");
        cx.simulate_click(edit.center(), Modifiers::none());
        workspace.update(cx, |this, cx| {
            let editor = this
                .profile_dialog
                .as_ref()
                .expect("dialog")
                .editor
                .as_ref()
                .expect("editor");
            editor
                .name
                .update(cx, |input, cx| input.set_value("Unsaved edit", cx));
            editor
                .destination
                .update(cx, |input, cx| input.set_value("invalid host", cx));
        });
        let save = cx.debug_bounds("guic-button-Save").expect("save");
        cx.simulate_click(save.center(), Modifiers::none());
        workspace.update(cx, |this, _| {
            let dialog = this.profile_dialog.as_ref().expect("dialog");
            assert!(dialog.editor.is_some());
            assert!(dialog.error.is_some());
            assert_eq!(this.settings.ssh_profiles, vec![managed.clone()]);
        });
        for (width, height) in [(480.0, 360.0), (800.0, 600.0)] {
            cx.simulate_resize(size(px(width), px(height)));
            let card = cx.debug_bounds("guic-dialog-card").expect("editor card");
            let save = cx.debug_bounds("guic-button-Save").expect("save");
            assert!(card.left() >= px(0.0) && card.right() <= px(width));
            assert!(card.top() >= px(0.0) && card.bottom() <= px(height));
            assert!(card.contains(&save.bottom_right()));
        }
        cx.simulate_keystrokes("escape");
        workspace.update(cx, |this, _| {
            assert!(
                this.profile_dialog
                    .as_ref()
                    .expect("picker")
                    .editor
                    .is_none()
            );
            assert_eq!(this.settings.ssh_profiles, vec![managed.clone()]);
        });
    }
}
