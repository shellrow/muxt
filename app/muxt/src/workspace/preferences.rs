//! Applying settings, updating profiles, and reloading configuration.
use super::bindings::apply_workspace_key_bindings;
use super::workspace_storage::{platform_state_directory, settings_path};
use super::*;
use crate::diagnostics::install_crash_reporter;

impl TerminalWorkspace {
    pub(super) fn set_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        self.terminal_font_size = size.clamp(8, 48);
        self.mark_structure_changed();
        cx.notify();
    }

    pub(super) fn apply_setting(
        &mut self,
        operation: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.apply_local_action(operation, target, window, cx) {
            return;
        }
        if self.apply_sftp_explorer_action(operation, target, window, cx) {
            return;
        }
        match operation {
            "sftp.local_up" | "sftp.local_open" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    let path = if operation == "sftp.local_up" {
                        browser
                            .local_path
                            .parent()
                            .unwrap_or(&browser.local_path)
                            .to_path_buf()
                    } else if browser
                        .local_entries
                        .iter()
                        .any(|entry| entry.name == target && entry.directory && !entry.symlink)
                    {
                        browser.local_path.join(target)
                    } else {
                        return;
                    };
                    browser.local_path = path;
                    self.refresh_sftp_local(cx);
                }
                return;
            }
            "sftp.local_refresh" => {
                self.refresh_sftp_local(cx);
                return;
            }
            "sftp.refresh" => {
                self.refresh_sftp_browser(cx);
                return;
            }
            "sftp.hidden" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.toggle_hidden();
                }
                self.prune_sftp_selection(sftp_explorer::Side::Local);
                self.prune_sftp_selection(sftp_explorer::Side::Remote);
                cx.notify();
                return;
            }
            "sftp.sort" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.cycle_sort();
                }
                cx.notify();
                return;
            }
            "sftp.decision" => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.cycle_transfer_decision();
                }
                cx.notify();
                return;
            }
            "sftp.up" => {
                self.navigate_sftp(None, cx);
                return;
            }
            "sftp.open" => {
                self.navigate_sftp(Some(target), cx);
                return;
            }
            "sftp.mkdir" => {
                self.begin_sftp_prompt(SftpPrompt::CreateDirectory, String::new(), window, cx);
                return;
            }
            "sftp.rename" => {
                if let Some(browser) = self.sftp_browser.as_ref()
                    && let Ok(path) = browser.remote_path.join(target)
                {
                    self.begin_sftp_prompt(SftpPrompt::Rename(path), target.into(), window, cx);
                }
                return;
            }
            "sftp.delete" => {
                if let Some(browser) = self.sftp_browser.as_ref()
                    && let Some(entry) = browser.entries.iter().find(|entry| entry.name == target)
                    && let Ok(path) = browser.remote_path.join(target)
                {
                    self.pending_confirmation = Some(PendingConfirmation::DeleteRemote(vec![(
                        path,
                        entry.directory && !entry.symlink,
                    )]));
                    cx.notify();
                }
                return;
            }
            "sftp.download" => {
                if let Some(entry) = self
                    .sftp_browser
                    .as_ref()
                    .and_then(|browser| browser.entries.iter().find(|entry| entry.name == target))
                    .cloned()
                    && !entry.directory
                    && !entry.symlink
                {
                    self.queue_sftp_download(&entry.name, entry.size, cx);
                }
                return;
            }
            "sftp.upload" => {
                self.choose_sftp_uploads(cx);
                return;
            }
            "sftp.upload_path" => {
                self.queue_sftp_upload(PathBuf::from(target), cx);
                return;
            }
            "sftp.local_directory" => {
                self.choose_sftp_local_directory(cx);
                return;
            }
            "sftp.cancel" => {
                if let Ok(id) = target.parse() {
                    self.cancel_sftp_transfer(id, cx);
                }
                return;
            }
            "sftp.retry" => {
                if let Ok(id) = target.parse() {
                    self.retry_sftp_transfer(id, cx);
                }
                return;
            }
            "sftp.cleanup" => {
                if let Ok(id) = target.parse()
                    && !self.sftp_cancellations.contains_key(&id)
                    && let Some(path) = self.sftp_download_destinations.get(&id)
                {
                    match fs::remove_file(path.directory.path().join("payload")) {
                        Ok(()) => {
                            self.sftp_download_destinations.remove(&id);
                            if let Some(browser) = self.sftp_browser.as_mut() {
                                browser.transfers.remove_finished(id);
                            }
                            self.status = SharedString::from("Removed partial download");
                        }
                        Err(error) => {
                            self.status = SharedString::from(format!(
                                "Could not remove partial download: {error}"
                            ));
                        }
                    }
                }
                cx.notify();
                return;
            }
            "sftp.terminal" => {
                if let Some(profile_id) = self
                    .sftp_browser
                    .as_ref()
                    .filter(|browser| {
                        self.ssh_profiles
                            .iter()
                            .any(|profile| browser.matches_profile(profile))
                    })
                    .map(|browser| browser.profile_id.clone())
                {
                    self.close_sftp_browser(window, cx);
                    self.open_remote(&profile_id, true, cx);
                    self.focus_active_terminal_next_frame(window, cx);
                }
                return;
            }
            "navigator.toggle" => {
                self.navigator_visible = !self.navigator_visible;
                self.settings.navigator_visible = self.navigator_visible;
            }
            "navigator.collapse" => {
                self.navigator_collapsed = !self.navigator_collapsed;
            }
            "font.decrease" => {
                self.terminal_font_size = self.terminal_font_size.saturating_sub(1).max(8);
                self.settings.terminal_font_size = self.terminal_font_size;
            }
            "font.increase" => {
                self.terminal_font_size = self.terminal_font_size.saturating_add(1).min(48);
                self.settings.terminal_font_size = self.terminal_font_size;
            }
            "font.reset" => {
                self.terminal_font_size = 14;
                self.settings.terminal_font_size = 14;
            }
            "font.weight" => {
                if let Ok(value @ (300 | 400 | 600 | 700)) = target.parse() {
                    self.settings.terminal_font_weight = value;
                }
            }
            "font.line_height" => {
                if let Ok(value @ (100 | 110 | 125 | 150)) = target.parse() {
                    self.settings.terminal_line_height_percent = value;
                }
            }
            "font.ligatures" => {
                self.settings.terminal_ligatures = !self.settings.terminal_ligatures;
            }
            "theme.set" => {
                self.settings.theme = match target {
                    "dark" => ThemePreference::Dark,
                    "light" => ThemePreference::Light,
                    "contrast-dark" => ThemePreference::HighContrastDark,
                    "contrast-light" => ThemePreference::HighContrastLight,
                    _ => return,
                };
                cx.set_global(configured_theme(self.settings.theme));
            }
            "motion.toggle" => self.settings.reduced_motion = !self.settings.reduced_motion,
            "bell.toggle" => {
                self.settings.bell_behavior = match self.settings.bell_behavior {
                    BellBehavior::None => BellBehavior::Visual,
                    BellBehavior::Visual => BellBehavior::None,
                };
            }
            "scrollback.set" => {
                let Ok(value @ 0..=1_000_000) = target.parse() else {
                    return;
                };
                self.settings.scrollback_lines = value;
            }
            "width.set" => {
                let Ok(value @ (1 | 2)) = target.parse() else {
                    return;
                };
                self.settings.ambiguous_width = value;
            }
            "cursor.set" => {
                self.settings.cursor = match target {
                    "application" => CursorPreference::Application,
                    "block" => CursorPreference::Block,
                    "underline" => CursorPreference::Underline,
                    "bar" => CursorPreference::Bar,
                    _ => return,
                };
            }
            "close_confirmation.toggle" => {
                self.settings.confirm_close_running = !self.settings.confirm_close_running;
            }
            "paste_confirmation.toggle" => {
                self.settings.confirm_multiline_paste = !self.settings.confirm_multiline_paste;
            }
            "copy_on_select.toggle" => {
                self.settings.copy_on_select = !self.settings.copy_on_select;
            }
            "login_shell.toggle" => {
                self.settings.login_shell = !self.settings.login_shell;
            }
            "notifications.toggle" => {
                self.settings.terminal_notifications = !self.settings.terminal_notifications;
            }
            "debug_logging.toggle" => {
                self.settings.debug_logging = !self.settings.debug_logging;
                self.reconfigure_diagnostic_logger();
            }
            "crash_reports.toggle" => {
                self.settings.crash_reports_enabled = !self.settings.crash_reports_enabled;
                let enabled = self.settings.crash_reports_enabled;
                if let Err(error) = configure_crash_reports(enabled) {
                    self.settings.crash_reports_enabled = false;
                    self.status = SharedString::from(format!(
                        "Crash reporting could not be enabled: {error}"
                    ));
                }
            }
            "performance_tracing.toggle" => {
                self.settings.performance_tracing_enabled =
                    !self.settings.performance_tracing_enabled;
                self.reconfigure_diagnostic_logger();
            }
            "profile.add" => {
                self.edit_remote_profile(None, window, cx);
                return;
            }
            "profile.edit" => {
                self.edit_remote_profile(Some(target), window, cx);
                return;
            }
            "profile.duplicate" => self.duplicate_profile(target),
            "profile.move_up" => self.move_profile(target, -1),
            "profile.move_down" => self.move_profile(target, 1),
            "profile.cycle_style" => self.cycle_profile_style(target),
            "profile.notifications" => self.toggle_profile_notifications(target),
            "profile.reconnect" => self.cycle_profile_reconnect(target),
            "profile.keepalive" => self.cycle_profile_keepalive(target),
            "profile.startup" => self.toggle_profile_startup(target),
            "profile.delete" => {
                self.pending_confirmation = Some(PendingConfirmation::DeleteProfile(target.into()));
                cx.notify();
                return;
            }
            "ssh.open_config" => {
                self.open_ssh_config(cx);
                return;
            }
            _ => {
                self.status =
                    SharedString::from(format!("Unknown settings operation: {operation}"));
                cx.notify();
                return;
            }
        }
        self.ssh_profiles = self.settings.merged_ssh_profiles();
        self.persist_settings();
        self.refresh_application_menus(cx);
        self.mark_structure_changed();
        cx.notify();
    }

    fn duplicate_profile(&mut self, profile_id: &str) {
        let Some(mut profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            self.status = SharedString::from(format!("SSH profile not found: {profile_id}"));
            return;
        };
        let base_id = format!("{}-copy", profile.id);
        let mut id = base_id.clone();
        let mut suffix = 2;
        while self.ssh_profiles.iter().any(|existing| existing.id == id) {
            id = format!("{base_id}-{suffix}");
            suffix += 1;
        }
        profile.id = id;
        profile.label = format!("{} Copy", profile.label);
        profile.use_ssh_config = false;
        self.settings.ssh_profiles.push(profile);
        self.status = SharedString::from("Duplicated SSH profile");
    }

    fn move_profile(&mut self, profile_id: &str, delta: isize) {
        let Some(index) = self
            .settings
            .ssh_profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "OpenSSH-discovered profiles are ordered by SSH config and cannot be reordered here",
            );
            return;
        };
        let destination = index
            .saturating_add_signed(delta)
            .min(self.settings.ssh_profiles.len().saturating_sub(1));
        if destination != index {
            self.settings.ssh_profiles.swap(index, destination);
            self.status = SharedString::from("Reordered SSH profile");
        }
    }

    fn cycle_profile_style(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before customizing its style",
            );
            return;
        };
        const STYLES: [(Option<&str>, Option<[u8; 3]>); 4] = [
            (None, None),
            (Some("●"), Some([59, 130, 246])),
            (Some("◆"), Some([16, 185, 129])),
            (Some("▲"), Some([245, 158, 11])),
        ];
        let current = STYLES
            .iter()
            .position(|(icon, color)| profile.icon.as_deref() == *icon && profile.color == *color)
            .unwrap_or(0);
        let (icon, color) = STYLES[(current + 1) % STYLES.len()];
        profile.icon = icon.map(str::to_string);
        profile.color = color;
        self.status = SharedString::from("Updated SSH profile style");
    }

    fn toggle_profile_notifications(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing notification policy",
            );
            return;
        };
        profile.notifications = !profile.notifications;
        self.status = SharedString::from(if profile.notifications {
            "Enabled terminal notifications for SSH profile"
        } else {
            "Disabled terminal notifications for SSH profile"
        });
    }

    fn cycle_profile_reconnect(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing reconnect policy",
            );
            return;
        };
        profile.reconnect_policy = match profile.reconnect_policy {
            ReconnectPolicy::Never => ReconnectPolicy::OnFailure,
            ReconnectPolicy::OnFailure => ReconnectPolicy::Always,
            ReconnectPolicy::Always => ReconnectPolicy::Never,
        };
        self.status = SharedString::from(format!(
            "Reconnect policy: {:?} ({} attempts, {} ms base delay)",
            profile.reconnect_policy, profile.reconnect_max_attempts, profile.reconnect_delay_ms
        ));
    }

    fn cycle_profile_keepalive(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing keepalive",
            );
            return;
        };
        profile.keepalive_seconds = match profile.keepalive_seconds {
            0 => 30,
            1..=30 => 60,
            _ => 0,
        };
        self.status = SharedString::from(if profile.keepalive_seconds == 0 {
            "SSH keepalive disabled".to_string()
        } else {
            format!("SSH keepalive: {} seconds", profile.keepalive_seconds)
        });
    }

    fn toggle_profile_startup(&mut self, profile_id: &str) {
        let Some(profile) = self
            .settings
            .ssh_profiles
            .iter_mut()
            .find(|profile| profile.id == profile_id)
        else {
            self.status = SharedString::from(
                "Duplicate an OpenSSH-discovered profile before changing startup behavior",
            );
            return;
        };
        profile.connect_on_startup = !profile.connect_on_startup;
        self.status = SharedString::from(if profile.connect_on_startup {
            "SSH profile will connect in a new tab on clean startup"
        } else {
            "SSH profile will remain manual on startup"
        });
    }

    pub(super) fn persist_settings(&mut self) {
        match settings_path().and_then(|path| self.settings.write(&path)) {
            Ok(()) => {
                self.settings_error = None;
                self.settings_modified = settings_path()
                    .ok()
                    .and_then(|path| path.metadata().ok())
                    .and_then(|metadata| metadata.modified().ok());
                if self.status.is_empty() {
                    self.status = SharedString::from("Saved settings");
                }
            }
            Err(error) => {
                self.settings_error =
                    Some(SharedString::from(format!("Unsaved settings: {error}")));
                self.status = SharedString::from(format!("Settings save failed: {error}"));
                self.log_diagnostic(
                    DiagnosticLevel::Error,
                    "settings",
                    &format!("Settings save failed: {error}"),
                );
            }
        }
    }

    pub(super) fn reload_settings_if_changed(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .settings_error
            .as_ref()
            .is_some_and(|error| error.starts_with("Unsaved settings:"))
        {
            return false;
        }
        if Instant::now() < self.settings_check_deadline {
            return false;
        }
        self.settings_check_deadline = Instant::now() + Duration::from_secs(1);
        let Ok(path) = settings_path() else {
            return false;
        };
        let modified = path
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        if modified.is_none() || modified == self.settings_modified {
            return false;
        }
        self.settings_modified = modified;
        match AppSettings::load_or_create(&path) {
            Ok(settings) if settings != self.settings => {
                let requires_new_session = settings.default_profile
                    != self.settings.default_profile
                    || settings.ssh_profiles != self.settings.ssh_profiles
                    || settings.ambiguous_width != self.settings.ambiguous_width
                    || settings.scrollback_lines != self.settings.scrollback_lines;
                let keymap_changed = settings.keymap != self.settings.keymap
                    || settings.keymap_macos != self.settings.keymap_macos
                    || settings.keymap_linux != self.settings.keymap_linux
                    || settings.keymap_windows != self.settings.keymap_windows;
                self.terminal_font_size = settings.terminal_font_size;
                self.navigator_visible = settings.navigator_visible;
                self.navigator_width = settings.navigator_width;
                let crash_reports_changed =
                    settings.crash_reports_enabled != self.settings.crash_reports_enabled;
                let logging_changed = settings.debug_logging != self.settings.debug_logging
                    || settings.performance_tracing_enabled
                        != self.settings.performance_tracing_enabled
                    || settings.diagnostic_log_files != self.settings.diagnostic_log_files
                    || settings.diagnostic_log_max_bytes != self.settings.diagnostic_log_max_bytes;
                self.settings = settings;
                cx.set_global(configured_theme(self.settings.theme));
                self.ssh_profiles = self.settings.merged_ssh_profiles();
                if keymap_changed {
                    apply_workspace_key_bindings(&self.settings, cx);
                }
                self.refresh_application_menus(cx);
                if logging_changed {
                    self.reconfigure_diagnostic_logger();
                }
                self.settings_error = None;
                if crash_reports_changed
                    && let Err(error) = configure_crash_reports(self.settings.crash_reports_enabled)
                {
                    self.status =
                        format!("Settings reloaded. Crash reporting is unavailable: {error}")
                            .into();
                    return true;
                }
                self.status = SharedString::from(if keymap_changed {
                    "Reloaded settings and applied key binding changes"
                } else if requires_new_session {
                    "Reloaded settings; profile and terminal limits apply to new sessions"
                } else {
                    "Reloaded settings and applied changes"
                });
                true
            }
            Ok(_) if self.settings_error.take().is_some() => {
                self.status = "Settings file is valid again".into();
                true
            }
            Ok(_) => false,
            Err(error) => {
                let message = format!("External settings edit is invalid: {error}");
                self.settings_error = Some(message.clone().into());
                self.status = SharedString::from(message.clone());
                self.log_diagnostic(DiagnosticLevel::Warning, "settings", &message);
                true
            }
        }
    }

    pub(super) fn reconfigure_diagnostic_logger(&mut self) {
        self.diagnostic_logger = platform_state_directory()
            .and_then(|directory| {
                DiagnosticLogger::new(
                    &directory.join("logs"),
                    self.settings.diagnostic_log_max_bytes,
                    self.settings.diagnostic_log_files,
                    self.settings.debug_logging || self.settings.performance_tracing_enabled,
                )
            })
            .ok();
    }

    pub(super) fn log_diagnostic(&mut self, level: DiagnosticLevel, category: &str, message: &str) {
        let Some(logger) = self.diagnostic_logger.as_mut() else {
            return;
        };
        if let Err(error) = logger.log(level, category, message) {
            self.diagnostic_logger = None;
            self.status = SharedString::from(format!(
                "Diagnostic logging was disabled after a write failure: {error}"
            ));
        }
    }
}

pub(super) const fn on_off(value: bool) -> &'static str {
    if value { "On" } else { "Off" }
}

pub(super) fn configured_theme(preference: ThemePreference) -> guic::tokens::Theme {
    let mut theme = match preference {
        ThemePreference::Dark => {
            let mut theme = guic::tokens::Theme::dark();
            // Keep large surfaces neutral; reserve blue for interactive accents.
            theme.color.background = rgb(0x1e1e1e);
            theme.color.foreground = rgb(0xd4d4d4);
            theme.color.muted = rgb(0x252525);
            theme.color.border = rgb(0x3c3c3c);
            theme.color.secondary = rgb(0x454545);
            theme.color.primary = rgb(0x3794ff);
            theme.color.ring = rgb(0x75beff);
            theme.color.accent = rgb(0x4daafc);
            theme.color.info = rgb(0x75beff);
            theme
        }
        ThemePreference::Light => guic::tokens::Theme::light(),
        ThemePreference::HighContrastDark => guic::tokens::Theme::high_contrast_dark(),
        ThemePreference::HighContrastLight => guic::tokens::Theme::high_contrast_light(),
    };
    // Keep transient surfaces at the toolbar's compact text scale. Small control
    // metrics stay unchanged, so the header retains its existing dimensions.
    theme.typography.text_md = theme.typography.text_sm;
    theme.typography.text_lg = 14.0;
    theme.spacing.x2 = 4.0;
    theme
}

pub(super) fn configure_crash_reports(enabled: bool) -> anyhow::Result<()> {
    if enabled {
        install_crash_reporter(platform_state_directory()?.join("crashes"), true)
    } else {
        install_crash_reporter(PathBuf::new(), false)
    }
}
