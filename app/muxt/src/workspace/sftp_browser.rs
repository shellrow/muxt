//! SFTP navigation, directory refreshes, and file operations.
use super::shell::find_executable;
use super::workspace_storage::current_working_directory;
use super::*;
use crate::sftp::run_sftp_batch_cancellable;

impl TerminalWorkspace {
    pub(super) fn open_file_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_confirmation.is_some() || self.sftp_browser.is_some() {
            return;
        }
        if let Some(profile) = self.active_ssh_launch() {
            self.search_open = false;
            self.pending_confirmation = Some(PendingConfirmation::OpenSftp(profile));
            cx.notify();
        } else {
            self.open_local_files(window, cx);
        }
    }

    fn active_ssh_launch(&mut self) -> Option<Arc<SshProfile>> {
        let pane = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)?;
        let launch = pane.ssh_launch.as_ref()?;
        if !matches!(
            pane.lifecycle,
            PaneLifecycle::Idle | PaneLifecycle::Running | PaneLifecycle::Busy
        ) || !pane.status.is_running()
            || !pane.session.as_mut()?.is_running()
        {
            return None;
        }
        // The profile ID can be reused for a different destination while SSH is running.
        let current = self
            .ssh_profiles
            .iter()
            .find(|profile| profile.id == launch.id)?;
        (current.native_sftp_args() == launch.native_sftp_args()).then(|| Arc::clone(launch))
    }

    pub(super) fn confirm_ssh_explorer(
        &mut self,
        launch: &Arc<SshProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Opening another browser would cancel the current browser's transfers.
        if self.sftp_browser.is_some() {
            return;
        }
        if self
            .active_ssh_launch()
            .is_some_and(|active| Arc::ptr_eq(&active, launch))
        {
            self.open_sftp_browser(&launch.id, cx);
        } else {
            self.status =
                "SSH session or profile changed. Select the SSH tab and try again.".into();
            self.focus_active_terminal_next_frame(window, cx);
        }
    }

    pub(super) fn open_sftp_browser(&mut self, profile_id: &str, cx: &mut Context<Self>) {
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
        let local_path = self
            .active_pane()
            .and_then(|pane| pane.working_directory.clone())
            .or_else(current_working_directory)
            .unwrap_or_else(|| PathBuf::from("."));
        match SftpBrowserState::new(profile.id.clone(), profile.label.clone(), local_path) {
            Ok(mut browser) => {
                browser.connection_args = profile.native_sftp_args();
                self.sftp_request_cancel.store(true, Ordering::Release);
                self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
                for cancellation in self.sftp_cancellations.values() {
                    cancellation.store(true, Ordering::Release);
                }
                self.sftp_cancellations.clear();
                self.sftp_download_destinations.clear();
                self.sftp_browser_generation = self.sftp_browser_generation.wrapping_add(1);
                self.sftp_ui = sftp_ui::SftpUi::new(cx);
                self.sftp_browser = Some(browser);
                self.info_dialog = Some(InfoDialog::SftpBrowser);
                self.refresh_sftp_local(cx);
                self.refresh_sftp_browser(cx);
            }
            Err(error) => {
                self.status = SharedString::from(format!("Could not open SFTP browser: {error}"));
                cx.notify();
            }
        }
    }

    pub(super) fn refresh_sftp_browser(&mut self, cx: &mut Context<Self>) {
        self.refresh_sftp_browser_with_error(None, cx);
    }

    fn refresh_sftp_browser_with_error(
        &mut self,
        mutation_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.error = Some("SSH profile changed or unavailable. Reopen the browser.".into());
            if let Ok(path) = RemotePath::parse(&self.sftp_ui.remote.view.directory) {
                browser.remote_path = path;
                browser.home_resolved = true;
            }
            self.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser.error = Some("OpenSSH `ssh` was not found on PATH".into());
            if let Ok(path) = RemotePath::parse(&self.sftp_ui.remote.view.directory) {
                browser.remote_path = path;
                browser.home_resolved = true;
            }
            self.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
            cx.notify();
            return;
        };
        browser.busy = true;
        browser.error = None;
        let resolving_home = !browser.home_resolved;
        let operation = if resolving_home {
            SftpOperation::ListHome
        } else {
            SftpOperation::List(browser.remote_path.clone())
        };
        let arguments = profile.native_sftp_args();
        self.sftp_request_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.sftp_request_cancel.clone();
        self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
        let request = self.sftp_request_sequence;
        let task = cx.background_executor().spawn(async move {
            run_sftp_batch_cancellable(
                &program,
                &arguments,
                &[operation],
                Duration::from_secs(30),
                cancelled,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|listing| {
                if resolving_home {
                    let (path, listing): (String, String) = serde_json::from_str(&listing)?;
                    Ok((Some(RemotePath::parse(&path)?), listing))
                } else {
                    Ok((None, listing))
                }
            });
            let _ = this.update(cx, |this, cx| {
                if request != this.sftp_request_sequence {
                    return;
                }
                if let Some(browser) = this.sftp_browser.as_mut() {
                    match result {
                        Ok((path, listing)) => {
                            if let Some(path) = path {
                                browser.remote_path = path;
                                browser.home_resolved = true;
                            }
                            browser.set_listing(&listing);
                            browser.error = mutation_error;
                            this.sync_sftp_explorer(sftp_explorer::Side::Remote, cx);
                        }
                        Err(error) => {
                            browser.busy = false;
                            browser.error = Some(error.to_string());
                            if let Ok(path) = RemotePath::parse(&this.sftp_ui.remote.view.directory)
                            {
                                browser.remote_path = path;
                                browser.home_resolved = true;
                            }
                            this.restore_sftp_explorer_path(sftp_explorer::Side::Remote, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn refresh_sftp_local(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        browser.local_request = browser.local_request.wrapping_add(1);
        browser.local_busy = true;
        browser.local_error = None;
        let request = browser.local_request;
        let generation = self.sftp_browser_generation;
        let path = browser.local_path.clone();
        let task = cx.background_executor().spawn(async move {
            let path = path.canonicalize()?;
            let entries = sftp::read_local_directory(&path)?;
            Ok::<_, anyhow::Error>((path, entries))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.sftp_browser_generation {
                    return;
                }
                let Some(browser) = this.sftp_browser.as_mut() else {
                    return;
                };
                if request != browser.local_request {
                    return;
                }
                browser.local_busy = false;
                match result {
                    Ok((path, entries)) => {
                        browser.local_path = path;
                        browser.local_entries = entries;
                        this.sync_sftp_explorer(sftp_explorer::Side::Local, cx);
                    }
                    Err(error) => {
                        browser.local_error = Some(error.to_string());
                        if !this.sftp_ui.local.view.directory.is_empty() {
                            browser.local_path = PathBuf::from(&this.sftp_ui.local.view.directory);
                        }
                        this.restore_sftp_explorer_path(sftp_explorer::Side::Local, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn navigate_sftp(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        if browser.busy || !browser.home_resolved {
            return;
        }
        let path = match name {
            Some(name) => browser.remote_path.join(name),
            None => Ok(browser.remote_path.parent()),
        };
        match path {
            Ok(path) => {
                browser.remote_path = path;
                self.refresh_sftp_browser(cx);
            }
            Err(error) => {
                browser.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn begin_sftp_prompt(
        &mut self,
        prompt: SftpPrompt,
        initial_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sftp_value = initial_value.clone();
        self.sftp_input = Self::create_sftp_input(initial_value, cx);
        self.sftp_prompt = Some(prompt);
        cx.notify();
        self.sftp_input.read(cx).focus_handle(cx).focus(window, cx);
    }

    pub(super) fn take_sftp_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SftpPrompt> {
        let prompt = self.sftp_prompt.take()?;
        let side = match prompt {
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_) => {
                sftp_explorer::Side::Local
            }
            SftpPrompt::Rename(_) | SftpPrompt::CreateDirectory => sftp_explorer::Side::Remote,
        };
        self.focus_sftp_explorer(side, window, cx);
        cx.notify();
        Some(prompt)
    }

    pub(super) fn commit_sftp_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.take_sftp_prompt(window, cx) else {
            return;
        };
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        if matches!(
            prompt,
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_)
        ) {
            self.commit_local_sftp_prompt(prompt, cx);
            return;
        }
        let operation = match prompt {
            SftpPrompt::CreateDirectory => browser
                .remote_path
                .join(&self.sftp_value)
                .map(SftpOperation::CreateDirectory),
            SftpPrompt::LocalRename(_) | SftpPrompt::LocalCreateDirectory(_) => return,
            SftpPrompt::Rename(from) => browser
                .remote_path
                .join(&self.sftp_value)
                .map(|to| SftpOperation::Rename { from, to }),
        };
        match operation {
            Ok(operation) => self.run_sftp_mutation(operation, cx),
            Err(error) => {
                if let Some(browser) = self.sftp_browser.as_mut() {
                    browser.error = Some(error.to_string());
                }
                cx.notify();
            }
        }
    }

    pub(super) fn run_sftp_mutation(&mut self, operation: SftpOperation, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.error = Some("SSH profile changed or unavailable. Reopen the browser.".into());
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser.error = Some("OpenSSH `ssh` was not found on PATH".into());
            cx.notify();
            return;
        };
        browser.busy = true;
        browser.error = None;
        let arguments = profile.native_sftp_args();
        self.sftp_request_cancel.store(true, Ordering::Release);
        self.sftp_request_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.sftp_request_cancel.clone();
        self.sftp_request_sequence = self.sftp_request_sequence.wrapping_add(1);
        let request = self.sftp_request_sequence;
        let task = cx.background_executor().spawn(async move {
            run_sftp_batch_cancellable(
                &program,
                &arguments,
                &[operation],
                Duration::from_secs(60),
                cancelled,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if request != this.sftp_request_sequence {
                    return;
                }
                this.refresh_sftp_browser_with_error(
                    result.err().map(|error| error.to_string()),
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }
}
