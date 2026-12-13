//! Bounded recursive transfers. Files commit atomically; a tree is not a snapshot.
use super::*;
use crate::sftp::{
    DirectoryProgress, finish_download, local_directory_target, local_download_destination,
};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};

const MAX_TREE_ENTRIES: usize = 32_768;
const MAX_TREE_DEPTH: usize = 64;
const MAX_TREE_PATH_BYTES: usize = 16 * 1024 * 1024;

struct TreeEntry {
    local: PathBuf,
    remote: RemotePath,
    directory: bool,
    size: u64,
}

fn check_local_type(path: &Path, directory: bool) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        !metadata.file_type().is_symlink(),
        "symbolic links are not transferred: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            metadata.file_attributes() & 0x400 == 0,
            "reparse points are not transferred: {}",
            path.display()
        );
    }
    ensure!(
        if directory {
            metadata.is_dir()
        } else {
            metadata.is_file()
        },
        "unsupported or changed file type: {}",
        path.display()
    );
    Ok(metadata)
}

impl<R: Read, W: Write> Client<R, W> {
    pub(super) fn delete_trees(&mut self, roots: &[(RemotePath, bool)]) -> Result<()> {
        ensure!(
            !roots.is_empty() && roots.len() <= MAX_TREE_ENTRIES,
            "Invalid deletion selection"
        );
        let selected = roots
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<std::collections::HashSet<_>>();
        ensure!(
            selected.len() == roots.len(),
            "Deletion selection contains duplicate paths"
        );
        let mut path_bytes = selected.iter().map(|path| path.len()).sum::<usize>();
        ensure!(
            path_bytes <= MAX_TREE_PATH_BYTES,
            "Deletion tree exceeds path memory limit"
        );
        for (root, _) in roots {
            ensure!(
                root.as_str() != "/",
                "Cannot delete the remote filesystem root"
            );
            ensure!(
                !root
                    .as_str()
                    .match_indices('/')
                    .skip(1)
                    .any(|(index, _)| selected.contains(&root.as_str()[..index])),
                "Deletion selection contains overlapping paths"
            );
            self.remote_directory_chain(&root.parent())?;
        }
        let mut stack = roots
            .iter()
            .cloned()
            .map(|(path, directory)| (path, 0usize, directory))
            .collect::<Vec<_>>();
        let mut plan = Vec::new();
        while let Some((path, depth, expected_directory)) = stack.pop() {
            self.check_cancelled()?;
            ensure!(
                depth <= MAX_TREE_DEPTH
                    && plan.len() < MAX_TREE_ENTRIES
                    && path_bytes <= MAX_TREE_PATH_BYTES,
                "Deletion tree exceeds traversal limits"
            );
            let (_, mode, _) = self
                .lstat(&path)?
                .ok_or_else(|| anyhow::anyhow!("Item no longer exists: {}", path.as_str()))?;
            let directory = mode & 0o170000 == 0o040000;
            ensure!(
                directory == expected_directory,
                "Item type changed since selection: {}",
                path.as_str()
            );
            if directory {
                let entries: Vec<SftpEntry> = serde_json::from_str(&self.listing(&path)?)?;
                for entry in entries {
                    ensure!(
                        plan.len() + stack.len() + 1 < MAX_TREE_ENTRIES,
                        "Deletion tree exceeds entry limit"
                    );
                    let child = path.join(&entry.name)?;
                    path_bytes += child.as_str().len();
                    ensure!(
                        path_bytes <= MAX_TREE_PATH_BYTES,
                        "Deletion tree exceeds path memory limit"
                    );
                    stack.push((child, depth + 1, entry.directory && !entry.symlink));
                }
            }
            plan.push((path, directory));
        }
        // Delete children before parents. Symbolic links are removed, never traversed.
        for (path, directory) in plan.into_iter().rev() {
            self.check_cancelled()?;
            self.remote_directory_chain(&path.parent())?;
            let (_, mode, _) = self
                .lstat(&path)?
                .ok_or_else(|| anyhow::anyhow!("Item no longer exists: {}", path.as_str()))?;
            ensure!(
                (mode & 0o170000 == 0o040000) == directory,
                "Item type changed before deletion: {}",
                path.as_str()
            );
            self.request(if directory { 15 } else { 13 }, &paths(&path), 101)
                .map_err(|error| anyhow::anyhow!("{}: {error}", path.as_str()))?;
        }
        Ok(())
    }

    fn lstat(&mut self, path: &RemotePath) -> Result<Option<(u64, u32, u32)>> {
        self.id = self.id.wrapping_add(1);
        let mut body = self.id.to_be_bytes().to_vec();
        body.extend(paths(path));
        self.send(7, &body)?;
        let (kind, mut packet) = self.receive()?;
        ensure!(packet.u32()? == self.id, "SFTP response id mismatch");
        if kind == 101 {
            let code = packet.u32()?;
            if code == 2 {
                return Ok(None);
            }
            bail!(
                "cannot inspect {}: SFTP error {code}: {}",
                path.as_str(),
                packet.text()?
            );
        }
        ensure!(kind == 105, "invalid SFTP attributes reply");
        Ok(Some(attributes(&mut packet)?))
    }

    fn check_remote_type(&mut self, path: &RemotePath, directory: bool) -> Result<Option<u64>> {
        let Some((size, mode, _)) = self.lstat(path)? else {
            return Ok(None);
        };
        ensure!(
            mode & 0o170000 == if directory { 0o040000 } else { 0o100000 },
            "unsupported, symbolic-link, or conflicting file type: {}",
            path.as_str()
        );
        Ok(Some(size))
    }

    fn remote_directory_chain(&mut self, path: &RemotePath) -> Result<()> {
        let mut current = path.clone();
        loop {
            ensure!(
                self.check_remote_type(&current, true)?.is_some(),
                "remote directory disappeared: {}",
                current.as_str()
            );
            if current.as_str() == "/" {
                break;
            }
            current = current.parent();
        }
        Ok(())
    }

    fn local_directory_chain(&self, path: &Path, root: &Path) -> Result<()> {
        let mut current = path;
        loop {
            self.check_cancelled()?;
            check_local_type(current, true)?;
            if current == root {
                break;
            }
            current = current
                .parent()
                .ok_or_else(|| anyhow::anyhow!("directory escaped transfer root"))?;
            ensure!(current.starts_with(root), "directory escaped transfer root");
        }
        Ok(())
    }

    fn reset_tree_progress(&mut self) -> Arc<DirectoryProgress> {
        let progress = self
            .directory_progress
            .get_or_insert_with(|| Arc::new(DirectoryProgress::default()))
            .clone();
        progress.planned.store(false, Ordering::Release);
        progress.bytes.store(0, Ordering::Release);
        progress.completed_files.store(0, Ordering::Release);
        self.progress_base = 0;
        progress
    }

    fn finish_plan(&self, plan: &[TreeEntry], progress: &DirectoryProgress) -> Result<()> {
        let mut bytes = 0u64;
        let mut files = 0u64;
        for entry in plan.iter().filter(|entry| !entry.directory) {
            bytes = bytes
                .checked_add(entry.size)
                .ok_or_else(|| anyhow::anyhow!("tree size overflow"))?;
            files += 1;
        }
        progress.total_bytes.store(bytes, Ordering::Release);
        progress.total_files.store(files, Ordering::Release);
        progress.planned.store(true, Ordering::Release);
        Ok(())
    }

    fn plan_upload(&self, local: &Path, remote: &RemotePath) -> Result<Vec<TreeEntry>> {
        let mut plan = Vec::new();
        let mut stack = vec![(local.to_path_buf(), remote.clone(), 0usize)];
        let mut path_bytes = local.as_os_str().len() + remote.as_str().len();
        while let Some((local, remote, depth)) = stack.pop() {
            self.check_cancelled()?;
            ensure!(
                depth <= MAX_TREE_DEPTH && plan.len() < MAX_TREE_ENTRIES,
                "directory tree exceeds entry or depth limit"
            );
            let metadata = fs::symlink_metadata(&local)?;
            let directory = metadata.is_dir();
            check_local_type(&local, directory)?;
            ensure!(
                path_bytes <= MAX_TREE_PATH_BYTES,
                "directory tree exceeds path memory limit"
            );
            if directory {
                for item in fs::read_dir(&local)? {
                    self.check_cancelled()?;
                    let item = item?;
                    let name = item.file_name().into_string().map_err(|_| {
                        anyhow::anyhow!("non-UTF-8 filename in {}", local.display())
                    })?;
                    ensure!(
                        plan.len() + stack.len() < MAX_TREE_ENTRIES,
                        "directory tree exceeds entry limit"
                    );
                    let child_local = item.path();
                    let child_remote = remote.join(&name)?;
                    path_bytes += child_local.as_os_str().len() + child_remote.as_str().len();
                    ensure!(
                        path_bytes <= MAX_TREE_PATH_BYTES,
                        "directory tree exceeds path memory limit"
                    );
                    stack.push((child_local, child_remote, depth + 1));
                }
            }
            plan.push(TreeEntry {
                local,
                remote,
                directory,
                size: metadata.len(),
            });
        }
        Ok(plan)
    }

    fn plan_download(&mut self, remote: &RemotePath, local: &Path) -> Result<Vec<TreeEntry>> {
        let mut plan = Vec::new();
        let mut stack = vec![(remote.clone(), local.to_path_buf(), 0usize)];
        let mut path_bytes = local.as_os_str().len() + remote.as_str().len();
        while let Some((remote, local, depth)) = stack.pop() {
            self.check_cancelled()?;
            ensure!(
                depth <= MAX_TREE_DEPTH && plan.len() < MAX_TREE_ENTRIES,
                "directory tree exceeds entry or depth limit"
            );
            let (size, mode, _) = self
                .lstat(&remote)?
                .ok_or_else(|| anyhow::anyhow!("source disappeared: {}", remote.as_str()))?;
            let directory = mode & 0o170000 == 0o040000;
            ensure!(
                directory || mode & 0o170000 == 0o100000,
                "symbolic links and special files are not transferred: {}",
                remote.as_str()
            );
            ensure!(
                path_bytes <= MAX_TREE_PATH_BYTES,
                "directory tree exceeds path memory limit"
            );
            if directory {
                let entries: Vec<SftpEntry> = serde_json::from_str(&self.listing(&remote)?)?;
                for entry in entries {
                    ensure!(
                        plan.len() + stack.len() < MAX_TREE_ENTRIES,
                        "directory tree exceeds entry limit"
                    );
                    let child_remote = remote.join(&entry.name)?;
                    let child_local = local_download_destination(&local, &entry.name)?;
                    path_bytes += child_local.as_os_str().len() + child_remote.as_str().len();
                    ensure!(
                        path_bytes <= MAX_TREE_PATH_BYTES,
                        "directory tree exceeds path memory limit"
                    );
                    stack.push((child_remote, child_local, depth + 1));
                }
            }
            plan.push(TreeEntry {
                local,
                remote,
                directory,
                size,
            });
        }
        Ok(plan)
    }

    fn create_remote_directory(&mut self, path: &RemotePath) -> Result<()> {
        let mut body = paths(path);
        body.extend(0u32.to_be_bytes());
        self.request(14, &body, 101)?;
        Ok(())
    }

    pub(super) fn upload_tree(
        &mut self,
        local: &Path,
        remote: &RemotePath,
        decision: TransferDecision,
    ) -> Result<()> {
        let progress = self.reset_tree_progress();
        check_local_type(local, true)?;
        let local = local.canonicalize()?;
        let plan = self.plan_upload(&local, remote)?;
        self.finish_plan(&plan, &progress)?;
        self.remote_directory_chain(&remote.parent())?;
        let exists = self.check_remote_type(remote, true)?.is_some();
        ensure!(
            !exists
                || decision != TransferDecision::Rename
                || progress.root_created.load(Ordering::Acquire),
            "destination folder already exists; choose another name or conflict policy"
        );
        if !exists {
            self.create_remote_directory(remote)?;
            progress.root_created.store(true, Ordering::Release);
        }
        for entry in plan {
            self.check_cancelled()?;
            if entry.remote == *remote {
                continue;
            }
            self.local_directory_chain(
                entry
                    .local
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("missing source parent"))?,
                &local,
            )?;
            check_local_type(&entry.local, entry.directory)?;
            self.remote_directory_chain(&entry.remote.parent())?;
            let exists = self
                .check_remote_type(&entry.remote, entry.directory)?
                .is_some();
            if entry.directory {
                if !exists {
                    self.create_remote_directory(&entry.remote)?;
                }
                continue;
            }
            // Retrying a Keep Both tree verifies completed files instead of duplicating them.
            let file_decision = if !exists {
                TransferDecision::Rename
            } else if decision == TransferDecision::Rename {
                TransferDecision::Resume
            } else {
                decision
            };
            self.upload(&entry.local, &entry.remote, file_decision)
                .map_err(|error| anyhow::anyhow!("{}: {error}", entry.remote.as_str()))?;
            self.progress_base = self.progress_base.saturating_add(entry.size);
            self.report_progress(0);
            progress.completed_files.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }

    pub(super) fn download_tree(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        decision: TransferDecision,
    ) -> Result<()> {
        let progress = self.reset_tree_progress();
        ensure!(
            self.check_remote_type(remote, true)?.is_some(),
            "source folder does not exist"
        );
        self.remote_directory_chain(remote)?;
        let local = local_directory_target(local)?;
        let plan = self.plan_download(remote, &local)?;
        self.finish_plan(&plan, &progress)?;
        let exists = local.try_exists()?;
        ensure!(
            !exists
                || decision != TransferDecision::Rename
                || progress.root_created.load(Ordering::Acquire),
            "destination folder already exists; choose another name or conflict policy"
        );
        if !exists {
            fs::create_dir(&local)?;
            progress.root_created.store(true, Ordering::Release);
        }
        check_local_type(&local, true)?;
        for entry in plan {
            self.check_cancelled()?;
            if entry.local == local {
                continue;
            }
            self.remote_directory_chain(&entry.remote.parent())?;
            ensure!(
                self.check_remote_type(&entry.remote, entry.directory)?
                    .is_some(),
                "source disappeared: {}",
                entry.remote.as_str()
            );
            let parent = entry
                .local
                .parent()
                .ok_or_else(|| anyhow::anyhow!("missing destination parent"))?;
            self.local_directory_chain(parent, &local)?;
            let exists = match fs::symlink_metadata(&entry.local) {
                Ok(_) => {
                    check_local_type(&entry.local, entry.directory)?;
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            if entry.directory {
                if !exists {
                    fs::create_dir(&entry.local)?;
                }
                continue;
            }
            let file_decision = if !exists {
                TransferDecision::Rename
            } else if decision == TransferDecision::Rename {
                TransferDecision::Resume
            } else {
                decision
            };
            let staging = crate::storage::staging_directory(parent, ".muxt-transfer-")?;
            let partial = staging.path().join("payload");
            if exists && file_decision == TransferDecision::Resume {
                let mut source = crate::sftp::open_download_file(&entry.local)?;
                let mut target = crate::sftp::open_download_file(&partial)?;
                let mut buffer = [0u8; CHUNK];
                loop {
                    self.check_cancelled()?;
                    let count = source.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    target.write_all(&buffer[..count])?;
                }
            }
            self.download(&entry.remote, &partial, file_decision)
                .map_err(|error| anyhow::anyhow!("{}: {error}", entry.remote.as_str()))?;
            self.check_cancelled()?;
            self.local_directory_chain(parent, &local)?;
            finish_download(&partial, &entry.local, file_decision)?;
            self.progress_base = self.progress_base.saturating_add(entry.size);
            self.report_progress(0);
            progress.completed_files.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::{SftpOperation, run_sftp_directory_with_progress};
    use std::{sync::atomic::AtomicBool, time::Duration};

    fn run(
        operation: SftpOperation,
        decision: TransferDecision,
        progress: Arc<DirectoryProgress>,
    ) -> Result<String> {
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|path| Path::new(path).is_file())
            .expect("OpenSSH SFTP test server");
        run_sftp_directory_with_progress(
            Path::new("ssh"),
            &["-D".into(), server.into()],
            &operation,
            decision,
            Duration::from_secs(15),
            Arc::new(AtomicBool::new(false)),
            progress,
        )
    }
    fn remote(path: &Path) -> RemotePath {
        RemotePath::parse(path.to_str().expect("recursive transfer fixture or result"))
            .expect("recursive transfer fixture or result")
    }

    #[cfg(unix)]
    #[test]
    fn remote_recursive_delete_handles_multiple_roots_and_does_not_follow_links() {
        if !["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .iter()
            .any(|path| Path::new(path).is_file())
        {
            return;
        }
        let temp = tempfile::tempdir().expect("fixture");
        let outside = tempfile::tempdir().expect("outside");
        let root = temp.path().canonicalize().expect("root");
        fs::write(outside.path().join("keep"), "safe").expect("outside file");
        let folder = root.join("folder");
        fs::create_dir_all(folder.join("nested/empty")).expect("nested folder");
        fs::write(folder.join("nested/.hidden"), "remove").expect("hidden file");
        std::os::unix::fs::symlink(outside.path(), folder.join("link")).expect("link");
        std::os::unix::fs::symlink("missing", folder.join("broken-link")).expect("broken link");
        let file = root.join("other.txt");
        fs::write(&file, "remove").expect("file");
        for selection in [
            vec![(remote(&folder), false)],
            vec![
                (remote(&folder), true),
                (remote(&folder.join("nested")), true),
            ],
            vec![(remote(&file), false), (remote(&file), false)],
        ] {
            assert!(
                run(
                    SftpOperation::DeleteItems(selection),
                    TransferDecision::Overwrite,
                    Arc::default()
                )
                .is_err()
            );
            assert!(folder.join("nested/.hidden").exists());
            assert!(file.exists());
        }
        // Validate the complete selection before removing anything.
        assert!(
            run(
                SftpOperation::DeleteItems(vec![
                    (remote(&file), false),
                    (remote(&root.join("missing")), false)
                ]),
                TransferDecision::Overwrite,
                Arc::default()
            )
            .is_err()
        );
        assert!(file.exists());
        run(
            SftpOperation::DeleteItems(vec![(remote(&folder), true), (remote(&file), false)]),
            TransferDecision::Overwrite,
            Arc::default(),
        )
        .expect("delete selection");
        assert!(!folder.exists());
        assert!(!file.exists());
        assert_eq!(
            fs::read_to_string(outside.path().join("keep")).expect("preserved outside file"),
            "safe"
        );
    }

    #[test]
    fn recursive_roundtrip_includes_hidden_empty_and_binary_entries_and_retries() {
        if !["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .iter()
            .any(|path| Path::new(path).is_file())
        {
            return;
        }
        let temp = tempfile::tempdir().expect("recursive transfer fixture or result");
        let root = temp
            .path()
            .canonicalize()
            .expect("recursive transfer fixture or result");
        let source = root.join("source");
        fs::create_dir_all(source.join("nested/empty"))
            .expect("recursive transfer fixture or result");
        fs::write(source.join(".hidden"), b"hidden").expect("recursive transfer fixture or result");
        let binary = (0..100_000).map(|i| (i % 256) as u8).collect::<Vec<_>>();
        fs::write(source.join("nested/binary [x].dat"), &binary)
            .expect("recursive transfer fixture or result");
        let target = remote(&root.join("remote"));
        let upload = SftpOperation::UploadDirectory {
            local: source,
            remote: target.clone(),
        };
        let progress = Arc::new(DirectoryProgress::default());
        run(upload.clone(), TransferDecision::Rename, progress.clone())
            .expect("recursive transfer fixture or result");
        assert_eq!(progress.total_files.load(Ordering::Acquire), 2);
        assert_eq!(progress.completed_files.load(Ordering::Acquire), 2);
        assert_eq!(progress.bytes.load(Ordering::Acquire), 100006);
        run(upload.clone(), TransferDecision::Rename, progress)
            .expect("recursive transfer fixture or result");
        assert!(run(upload.clone(), TransferDecision::Rename, Arc::default()).is_err());
        fs::write(root.join("remote/.hidden"), b"hi")
            .expect("recursive transfer fixture or result");
        fs::remove_file(root.join("remote/nested/binary [x].dat"))
            .expect("recursive transfer fixture or result");
        run(upload, TransferDecision::Resume, Arc::default())
            .expect("recursive transfer fixture or result");
        let downloaded = root.join("downloaded");
        let download = SftpOperation::DownloadDirectory {
            remote: target,
            local: downloaded.clone(),
        };
        let progress = Arc::new(DirectoryProgress::default());
        run(download.clone(), TransferDecision::Rename, progress.clone())
            .expect("recursive transfer fixture or result");
        run(download.clone(), TransferDecision::Rename, progress)
            .expect("recursive transfer fixture or result");
        assert_eq!(
            fs::read(downloaded.join("nested/binary [x].dat"))
                .expect("recursive transfer fixture or result"),
            binary
        );
        assert!(downloaded.join("nested/empty").is_dir());
        assert_eq!(
            fs::read(downloaded.join(".hidden")).expect("recursive transfer fixture or result"),
            b"hidden"
        );
        fs::write(downloaded.join("unrelated"), b"keep")
            .expect("recursive transfer fixture or result");
        fs::write(downloaded.join(".hidden"), b"wrong")
            .expect("recursive transfer fixture or result");
        assert!(run(download.clone(), TransferDecision::Resume, Arc::default()).is_err());
        assert_eq!(
            fs::read(downloaded.join(".hidden")).expect("recursive transfer fixture or result"),
            b"wrong"
        );
        run(download, TransferDecision::Overwrite, Arc::default())
            .expect("recursive transfer fixture or result");
        assert_eq!(
            fs::read(downloaded.join("unrelated")).expect("recursive transfer fixture or result"),
            b"keep"
        );
        assert_eq!(
            fs::read(downloaded.join(".hidden")).expect("recursive transfer fixture or result"),
            b"hidden"
        );
    }

    #[test]
    fn recursive_cancel_and_retry_preserves_completed_files() {
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|path| Path::new(path).is_file());
        let Some(server) = server else {
            return;
        };
        if !["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .iter()
            .any(|path| Path::new(path).is_file())
        {
            return;
        }
        let temp = tempfile::tempdir().expect("recursive transfer fixture or result");
        let root = temp
            .path()
            .canonicalize()
            .expect("recursive transfer fixture or result");
        let source = root.join("source");
        fs::create_dir(&source).expect("recursive transfer fixture or result");
        let payload = vec![73u8; 4 * 1024 * 1024];
        fs::write(source.join("large.bin"), &payload)
            .expect("recursive transfer fixture or result");
        for upload in [true, false] {
            let target = root.join(if upload { "remote" } else { "local" });
            let operation = if upload {
                SftpOperation::UploadDirectory {
                    local: source.clone(),
                    remote: remote(&target),
                }
            } else {
                SftpOperation::DownloadDirectory {
                    remote: remote(&source),
                    local: target.clone(),
                }
            };
            let progress = Arc::new(DirectoryProgress::default());
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_op = operation.clone();
            let worker_progress = progress.clone();
            let worker_cancelled = cancelled.clone();
            let worker = std::thread::spawn(move || {
                run_sftp_directory_with_progress(
                    Path::new("ssh"),
                    &["-D".into(), server.into()],
                    &worker_op,
                    TransferDecision::Rename,
                    Duration::from_secs(15),
                    worker_cancelled,
                    worker_progress,
                )
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while progress.bytes.load(Ordering::Acquire) == 0
                && !worker.is_finished()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            cancelled.store(true, Ordering::Release);
            assert!(
                worker
                    .join()
                    .expect("recursive transfer fixture or result")
                    .is_err()
            );
            assert!(
                !target.join("large.bin").exists(),
                "interrupted file must not be published"
            );
            assert!(progress.root_created.load(Ordering::Acquire));
            run(operation, TransferDecision::Rename, progress)
                .expect("recursive transfer fixture or result");
            assert_eq!(
                fs::read(target.join("large.bin")).expect("recursive transfer fixture or result"),
                payload
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn recursive_symlinks_and_depth_limit_fail_before_creating_destination() {
        if !["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .iter()
            .any(|path| Path::new(path).is_file())
        {
            return;
        }
        let temp = tempfile::tempdir().expect("recursive transfer fixture or result");
        let root = temp
            .path()
            .canonicalize()
            .expect("recursive transfer fixture or result");
        let source = root.join("source");
        fs::create_dir(&source).expect("recursive transfer fixture or result");
        std::os::unix::fs::symlink(&root, source.join("link"))
            .expect("recursive transfer fixture or result");
        for upload in [true, false] {
            let target = root.join(if upload { "upload" } else { "download" });
            let op = if upload {
                SftpOperation::UploadDirectory {
                    local: source.clone(),
                    remote: remote(&target),
                }
            } else {
                SftpOperation::DownloadDirectory {
                    remote: remote(&source),
                    local: target.clone(),
                }
            };
            assert!(run(op, TransferDecision::Overwrite, Arc::default()).is_err());
            assert!(!target.exists());
        }
        fs::remove_file(source.join("link")).expect("recursive transfer fixture or result");
        let mut deep = source.clone();
        for _ in 0..65 {
            deep = deep.join("d");
        }
        fs::create_dir_all(deep).expect("recursive transfer fixture or result");
        let target = root.join("deep");
        assert!(
            run(
                SftpOperation::UploadDirectory {
                    local: source,
                    remote: remote(&target)
                },
                TransferDecision::Rename,
                Arc::default()
            )
            .is_err()
        );
        assert!(!target.exists());
    }
}
