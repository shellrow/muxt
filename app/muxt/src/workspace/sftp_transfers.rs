//! SFTP transfer destinations, queue, progress, and cancellation.
use super::shell::find_executable;
use super::*;
use crate::sftp::{
    TransferDecision, TransferState, finish_download, run_sftp_operation_with_progress,
    unique_download_path,
};
use gpui::PathPromptOptions;

impl TerminalWorkspace {
    pub(super) fn choose_sftp_uploads(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from("Upload")),
        });
        cx.spawn(async move |this, cx| {
            let selection = receiver.await;
            let _ = this.update(cx, |this, cx| match selection {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        this.queue_sftp_upload(path, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => {
                    this.status = SharedString::from(format!("File picker failed: {error}"));
                    cx.notify();
                }
                Err(error) => {
                    this.status = SharedString::from(format!("File picker closed: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn choose_sftp_local_directory(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from("Choose Download Folder")),
        });
        cx.spawn(async move |this, cx| {
            let selection = receiver.await;
            let _ = this.update(cx, |this, cx| match selection {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        match path.canonicalize() {
                            Ok(path) if path.is_dir() => {
                                if let Some(browser) = this.sftp_browser.as_mut() {
                                    browser.local_path = path;
                                }
                                this.refresh_sftp_local(cx);
                            }
                            Ok(_) => {
                                this.status = SharedString::from(
                                    "The selected download destination is not a directory",
                                );
                            }
                            Err(error) => {
                                this.status = SharedString::from(format!(
                                    "Download destination is unavailable: {error}"
                                ));
                            }
                        }
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => {
                    this.status = SharedString::from(format!("Folder picker failed: {error}"));
                    cx.notify();
                }
                Err(error) => {
                    this.status = SharedString::from(format!("Folder picker closed: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn queue_sftp_upload(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        if !browser.home_resolved || browser.busy {
            return;
        }
        let Some(name) = local.file_name().and_then(|name| name.to_str()) else {
            self.status = SharedString::from("Upload file name is not valid UTF-8");
            if let Some(browser) = &mut self.sftp_browser {
                browser.error = Some(self.status.to_string());
            }
            cx.notify();
            return;
        };
        let name = if browser.transfer_decision == TransferDecision::Rename
            && browser.entries.iter().any(|entry| entry.name == name)
        {
            unique_remote_name(name, &browser.entries)
        } else {
            name.to_string()
        };
        let remote = match browser.remote_path.join(&name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Upload path is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        let directory = local
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir());
        let total = if directory {
            None
        } else {
            local.metadata().ok().map(|metadata| metadata.len())
        };
        let operation = if directory {
            SftpOperation::UploadDirectory { local, remote }
        } else {
            SftpOperation::Upload { local, remote }
        };
        self.enqueue_sftp_transfer(operation, browser.transfer_decision, total, None, cx);
    }

    pub(super) fn queue_sftp_download(&mut self, name: &str, size: u64, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_ref() else {
            return;
        };
        let remote = match browser.remote_path.join(name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Download path is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        let requested = match sftp::local_download_destination(&browser.local_path, name) {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!("Download name is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        if browser
            .entries
            .iter()
            .any(|entry| entry.name == name && entry.directory && !entry.symlink)
        {
            let target = if browser.transfer_decision == TransferDecision::Rename {
                sftp::unique_directory_target(&requested)
            } else {
                sftp::local_directory_target(&requested)
            };
            match target {
                Ok(local) => self.enqueue_sftp_transfer(
                    SftpOperation::DownloadDirectory { remote, local },
                    browser.transfer_decision,
                    None,
                    None,
                    cx,
                ),
                Err(error) => {
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.error = Some(error.to_string());
                    }
                    cx.notify();
                }
            }
            return;
        }
        let final_path = match browser.transfer_decision {
            TransferDecision::Rename => unique_download_path(&requested),
            TransferDecision::Overwrite | TransferDecision::Resume => Ok(requested),
        };
        let final_path = match final_path {
            Ok(path) => path,
            Err(error) => {
                self.status =
                    SharedString::from(format!("Download destination is invalid: {error}"));
                if let Some(browser) = &mut self.sftp_browser {
                    browser.error = Some(self.status.to_string());
                }
                cx.notify();
                return;
            }
        };
        if self
            .sftp_download_destinations
            .values()
            .any(|destination| destination.path == final_path)
        {
            self.status = SharedString::from(
                "Download destination is reserved by another transfer; clean up or retry it first",
            );
            if let Some(browser) = &mut self.sftp_browser {
                browser.error = Some(self.status.to_string());
            }
            cx.notify();
            return;
        }
        let directory =
            match crate::storage::staging_directory(&browser.local_path, ".muxt-transfer-") {
                Ok(directory) => Arc::new(directory),
                Err(error) => {
                    self.status =
                        SharedString::from(format!("Could not reserve download storage: {error}"));
                    if let Some(browser) = &mut self.sftp_browser {
                        browser.error = Some(self.status.to_string());
                    }
                    cx.notify();
                    return;
                }
            };
        let partial = directory.path().join("payload");
        self.enqueue_sftp_transfer(
            SftpOperation::Download {
                remote,
                local: partial,
            },
            browser.transfer_decision,
            Some(size),
            Some(DownloadDestination {
                path: final_path,
                directory,
            }),
            cx,
        );
    }

    fn enqueue_sftp_transfer(
        &mut self,
        operation: SftpOperation,
        decision: TransferDecision,
        total: Option<u64>,
        final_download: Option<DownloadDestination>,
        cx: &mut Context<Self>,
    ) {
        let id = match self.sftp_browser.as_mut().and_then(|browser| {
            browser
                .transfers
                .enqueue_with_destination(
                    operation,
                    decision,
                    total,
                    final_download
                        .as_ref()
                        .map(|destination| destination.path.clone()),
                )
                .map_err(|error| browser.error = Some(error.to_string()))
                .ok()
        }) {
            Some(id) => id,
            None => {
                cx.notify();
                return;
            }
        };
        if let Some(path) = final_download {
            self.sftp_download_destinations.insert(id, path);
        }
        if let Some(browser) = self.sftp_browser.as_ref() {
            self.sftp_download_destinations
                .retain(|id, _| browser.transfers.get(*id).is_some());
        }
        self.pump_sftp_transfers(cx);
    }

    fn pump_sftp_transfers(&mut self, cx: &mut Context<Self>) {
        loop {
            let next = self.sftp_browser.as_ref().and_then(|browser| {
                (self
                    .sftp_cancellations
                    .len()
                    .max(browser.transfers.running_count())
                    < MAX_CONCURRENT_SFTP_TRANSFERS)
                    .then(|| browser.transfers.next_queued_id())
                    .flatten()
            });
            let Some(id) = next else {
                break;
            };
            self.launch_sftp_transfer(id, cx);
        }
    }

    fn launch_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(browser) = self.sftp_browser.as_mut() else {
            return;
        };
        let Some(transfer) = browser.transfers.get(id).cloned() else {
            return;
        };
        let Some(profile) = self
            .ssh_profiles
            .iter()
            .find(|profile| browser.matches_profile(profile))
            .cloned()
        else {
            browser.transfers.fail(
                id,
                "SSH profile changed or unavailable. Reopen the browser.",
            );
            cx.notify();
            return;
        };
        let Some(program) = find_executable("ssh") else {
            browser
                .transfers
                .fail(id, "OpenSSH `ssh` was not found on PATH");
            cx.notify();
            return;
        };
        browser.transfers.start(id, Instant::now());
        let cancelled = Arc::new(AtomicBool::new(false));
        self.sftp_cancellations.insert(id, cancelled.clone());
        let arguments = profile.native_sftp_args();
        let operation = transfer.operation.clone();
        let directory = matches!(
            operation,
            SftpOperation::UploadDirectory { .. } | SftpOperation::DownloadDirectory { .. }
        );
        let tree_progress = transfer.directory_progress.clone();
        tree_progress.planned.store(false, Ordering::Release);
        tree_progress.bytes.store(0, Ordering::Release);
        tree_progress.completed_files.store(0, Ordering::Release);
        let progress = if directory {
            tree_progress.bytes.clone()
        } else {
            Arc::new(AtomicU64::new(0))
        };
        let worker_progress = progress.clone();
        let decision = transfer.decision;
        let generation = self.sftp_browser_generation;
        let destination = self.sftp_download_destinations.get(&id).cloned();
        let timeout = Duration::from_secs(self.settings.sftp_transfer_timeout_seconds);
        let task = cx.background_executor().spawn(async move {
            let result = (|| -> anyhow::Result<String> {
                if let Some(destination) = &destination
                    && decision == TransferDecision::Resume
                    && destination.path.exists()
                {
                    let partial = destination.directory.path().join("payload");
                    if !partial.exists() {
                        let mut source = sftp::open_download_file(&destination.path)?;
                        let mut output = sftp::open_download_file(&partial)?;
                        let mut buffer = [0_u8; 32768];
                        loop {
                            anyhow::ensure!(
                                !cancelled.load(Ordering::Acquire),
                                "SFTP transfer cancelled"
                            );
                            let count = std::io::Read::read(&mut source, &mut buffer)?;
                            if count == 0 {
                                break;
                            }
                            output.write_all(&buffer[..count])?;
                        }
                    }
                }
                if directory {
                    return sftp::run_sftp_directory_with_progress(
                        &program,
                        &arguments,
                        &operation,
                        decision,
                        timeout,
                        cancelled,
                        tree_progress,
                    );
                }
                run_sftp_operation_with_progress(
                    &program,
                    &arguments,
                    &operation,
                    decision,
                    timeout,
                    cancelled,
                    Some(worker_progress),
                )
            })();
            (result, destination)
        });
        cx.spawn(async move |this, cx| {
            let (result, storage_guard) = task.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.sftp_browser_generation {
                    return;
                }
                this.finish_sftp_transfer(id, result, decision, storage_guard, cx);
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep_monitoring = this
                    .update(cx, |this, cx| {
                        if generation != this.sftp_browser_generation {
                            return false;
                        }
                        let Some(browser) = this.sftp_browser.as_mut() else {
                            return false;
                        };
                        let running = browser.transfers.get(id).is_some_and(|transfer| {
                            matches!(transfer.state, TransferState::Running)
                        });
                        if running {
                            browser
                                .transfers
                                .sync_directory_progress(id, Instant::now());
                            browser.transfers.update_progress(
                                id,
                                progress.load(Ordering::Acquire),
                                Instant::now(),
                            );
                            cx.notify();
                        }
                        running
                    })
                    .unwrap_or(false);
                if !keep_monitoring {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_sftp_transfer(
        &mut self,
        id: u64,
        result: anyhow::Result<String>,
        decision: TransferDecision,
        storage_guard: Option<DownloadDestination>,
        cx: &mut Context<Self>,
    ) {
        // Release the worker's staging directory reference before refreshing the listing.
        // The destination map retains failed downloads for retry or cleanup.
        drop(storage_guard);
        self.sftp_cancellations.remove(&id);
        let final_download = self.sftp_download_destinations.get(&id).cloned();
        let cancelled = self
            .sftp_browser
            .as_ref()
            .and_then(|browser| browser.transfers.get(id))
            .is_some_and(|transfer| transfer.state == TransferState::Cancelled);
        let result = result.and_then(|_| {
            anyhow::ensure!(!cancelled, "SFTP batch cancelled");
            if let Some(destination) = final_download {
                let partial = destination.directory.path().join("payload");
                finish_download(&partial, &destination.path, decision)?;
            }
            Ok(String::new())
        });
        if let Some(browser) = self.sftp_browser.as_mut() {
            browser
                .transfers
                .sync_directory_progress(id, Instant::now());
            if cancelled {
                browser.transfers.cancel(id);
            } else {
                match result {
                    Ok(_) => {
                        browser.transfers.complete(id, Instant::now());
                        self.sftp_download_destinations.remove(&id);
                    }
                    Err(error) => {
                        browser.transfers.fail(id, error.to_string());
                    }
                }
            }
        }
        let download = self
            .sftp_browser
            .as_ref()
            .and_then(|browser| browser.transfers.get(id))
            .is_some_and(|transfer| {
                matches!(
                    transfer.operation,
                    SftpOperation::Download { .. } | SftpOperation::DownloadDirectory { .. }
                )
            });
        if download {
            self.refresh_sftp_local(cx);
        } else {
            self.refresh_sftp_browser(cx);
        }
        self.pump_sftp_transfers(cx);
    }

    pub(super) fn cancel_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(cancelled) = self.sftp_cancellations.get(&id) {
            cancelled.store(true, Ordering::Release);
        }
        if let Some(browser) = self.sftp_browser.as_mut() {
            browser.transfers.cancel(id);
        }
        self.pump_sftp_transfers(cx);
        cx.notify();
    }

    pub(super) fn retry_sftp_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.sftp_cancellations.contains_key(&id) {
            return;
        }
        if self
            .sftp_browser
            .as_mut()
            .is_some_and(|browser| browser.transfers.retry(id))
        {
            self.pump_sftp_transfers(cx);
        }
    }
}

fn unique_remote_name(name: &str, entries: &[sftp::SftpEntry]) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|value| value.to_str());
    for suffix in 2..=10_000 {
        let candidate = extension.map_or_else(
            || format!("{stem} ({suffix})"),
            |extension| format!("{stem} ({suffix}).{extension}"),
        );
        if !entries.iter().any(|entry| entry.name == candidate) {
            return candidate;
        }
    }
    format!("{stem}-upload")
}

pub(super) fn transfer_decision_label(decision: TransferDecision) -> &'static str {
    match decision {
        TransferDecision::Overwrite => "Overwrite",
        TransferDecision::Resume => "Resume",
        TransferDecision::Rename => "Keep Both",
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
