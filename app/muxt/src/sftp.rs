use std::{
    collections::VecDeque,
    fs,
    io::Read as _,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use command_group::{CommandGroup, GroupChild};
#[cfg(test)]
use std::io::{Seek as _, Write as _};

const MAX_REMOTE_PATH_BYTES: usize = 4096;
const MAX_BATCH_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TRANSFERS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemotePath(String);

impl RemotePath {
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !value.is_empty() && value.len() <= MAX_REMOTE_PATH_BYTES,
            "remote path is empty or too long"
        );
        anyhow::ensure!(value.starts_with('/'), "remote path must be absolute");
        anyhow::ensure!(!value.contains('\0'), "remote path contains a null byte");
        anyhow::ensure!(
            !value.split('/').any(|component| component == ".."),
            "remote path traversal is not allowed"
        );
        let mut normalized = String::from("/");
        for component in value
            .split('/')
            .filter(|component| !component.is_empty() && *component != ".")
        {
            if normalized.len() > 1 {
                normalized.push('/');
            }
            normalized.push_str(component);
        }
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn join(&self, name: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(!name.is_empty(), "remote name is empty");
        anyhow::ensure!(
            name != "." && name != ".." && !name.contains('/') && !name.contains('\0'),
            "remote name contains an unsafe path component"
        );
        Self::parse(&format!("{}/{}", self.0.trim_end_matches('/'), name))
    }

    pub fn parent(&self) -> Self {
        if self.0 == "/" {
            return self.clone();
        }
        let parent =
            self.0.rsplit_once('/').map_or(
                "/",
                |(parent, _)| if parent.is_empty() { "/" } else { parent },
            );
        Self(parent.to_string())
    }

    #[cfg(test)]
    fn quoted(&self) -> String {
        quote_batch_argument(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SftpSort {
    Name,
    Size,
    Modified,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SftpEntry {
    pub name: String,
    pub permissions: String,
    pub size: u64,
    pub modified: String,
    pub directory: bool,
    pub symlink: bool,
}

pub struct SftpBrowserState {
    pub profile_id: String,
    pub profile_label: String,
    pub connection_args: Vec<String>,
    pub local_path: PathBuf,
    pub remote_path: RemotePath,
    pub home_resolved: bool,
    pub local_entries: Vec<SftpEntry>,
    pub local_error: Option<String>,
    pub local_busy: bool,
    pub local_request: u64,
    pub entries: Vec<SftpEntry>,
    raw_listing: String,
    pub show_hidden: bool,
    pub sort: SftpSort,
    pub transfer_decision: TransferDecision,
    pub busy: bool,
    pub error: Option<String>,
    pub transfers: SftpTransferQueue,
}

impl SftpBrowserState {
    pub fn new(
        profile_id: String,
        profile_label: String,
        local_path: PathBuf,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            profile_id,
            profile_label,
            connection_args: Vec::new(),
            local_path: local_path.canonicalize()?,
            remote_path: RemotePath::parse("/")?,
            home_resolved: false,
            local_entries: Vec::new(),
            local_error: None,
            local_busy: false,
            local_request: 0,
            entries: Vec::new(),
            raw_listing: String::new(),
            show_hidden: false,
            sort: SftpSort::Name,
            transfer_decision: TransferDecision::Rename,
            busy: false,
            error: None,
            transfers: SftpTransferQueue::default(),
        })
    }

    // A profile can be edited in another window while operations are queued.
    pub fn matches_profile(&self, profile: &crate::settings::SshProfile) -> bool {
        self.profile_id == profile.id && self.connection_args == profile.native_sftp_args()
    }

    pub fn set_listing(&mut self, source: &str) {
        self.raw_listing = source.to_string();
        self.entries = parse_protocol_listing(source, self.show_hidden, self.sort);
        self.error = None;
        self.busy = false;
    }

    pub fn cycle_sort(&mut self) {
        self.sort = match self.sort {
            SftpSort::Name => SftpSort::Size,
            SftpSort::Size => SftpSort::Modified,
            SftpSort::Modified => SftpSort::Name,
        };
        self.entries = parse_protocol_listing(&self.raw_listing, self.show_hidden, self.sort);
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.entries = parse_protocol_listing(&self.raw_listing, self.show_hidden, self.sort);
    }

    pub fn cycle_transfer_decision(&mut self) {
        self.transfer_decision = match self.transfer_decision {
            TransferDecision::Rename => TransferDecision::Overwrite,
            TransferDecision::Overwrite => TransferDecision::Resume,
            TransferDecision::Resume => TransferDecision::Rename,
        };
    }
}

/// Reads local metadata off the UI thread, without following symbolic links.
pub fn read_local_directory(path: &Path) -> anyhow::Result<Vec<SftpEntry>> {
    let mut entries = Vec::new();
    let mut retained = 0;
    for item in fs::read_dir(path)? {
        let item = item?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Directory contains a non-UTF-8 filename"))?;
        let metadata = match fs::symlink_metadata(item.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        retained += name.len() + 128;
        anyhow::ensure!(
            entries.len() < 32768 && retained <= 8 * 1024 * 1024,
            "directory exceeds memory limit"
        );
        entries.push(SftpEntry {
            name,
            permissions: {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    format!("{:04o}", metadata.permissions().mode() & 0o7777)
                }
                #[cfg(not(unix))]
                {
                    if metadata.permissions().readonly() {
                        "R"
                    } else {
                        "RW"
                    }
                    .into()
                }
            },
            size: metadata.len(),
            modified: format!(
                "{:010}",
                metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            ),
            directory: metadata.is_dir(),
            symlink: metadata.is_symlink(),
        });
    }
    Ok(entries)
}

#[cfg(test)]
pub fn visible_local_entries(browser: &SftpBrowserState) -> Vec<SftpEntry> {
    let mut entries = browser.local_entries.clone();
    sort_entries(&mut entries, browser.show_hidden, browser.sort);
    entries
}

fn parse_protocol_listing(source: &str, show_hidden: bool, sort: SftpSort) -> Vec<SftpEntry> {
    let mut entries: Vec<SftpEntry> = serde_json::from_str(source).unwrap_or_default();
    sort_entries(&mut entries, show_hidden, sort);
    entries
}

fn sort_entries(entries: &mut Vec<SftpEntry>, show_hidden: bool, sort: SftpSort) {
    entries.retain(|entry| show_hidden || !entry.name.starts_with('.'));
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| match sort {
                SftpSort::Name => left.name.cmp(&right.name),
                SftpSort::Size => left.size.cmp(&right.size),
                SftpSort::Modified => left.modified.cmp(&right.modified),
            })
            .then_with(|| left.name.cmp(&right.name))
    });
}

#[cfg(test)]
pub fn parse_long_listing(source: &str, show_hidden: bool, sort: SftpSort) -> Vec<SftpEntry> {
    let mut entries = source
        .lines()
        .filter_map(parse_listing_line)
        .filter(|entry| show_hidden || !entry.name.starts_with('.'))
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| match sort {
                SftpSort::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SftpSort::Size => left.size.cmp(&right.size),
                SftpSort::Modified => left.modified.cmp(&right.modified),
            })
            .then_with(|| left.name.cmp(&right.name))
    });
    entries
}

#[cfg(test)]
fn parse_listing_line(line: &str) -> Option<SftpEntry> {
    let mut fields = line.split_whitespace();
    let permissions = fields.next()?;
    if permissions.len() < 10 || !matches!(permissions.as_bytes()[0], b'-' | b'd' | b'l') {
        return None;
    }
    let _links = fields.next()?;
    let _owner = fields.next()?;
    let _group = fields.next()?;
    let size = fields.next()?.parse().ok()?;
    let month = fields.next()?;
    let day = fields.next()?;
    let time_or_year = fields.next()?;
    let mut remainder = line;
    for _ in 0..8 {
        remainder = remainder.trim_start_matches(char::is_whitespace);
        let end = remainder.find(char::is_whitespace)?;
        remainder = &remainder[end..];
    }
    let mut name = remainder
        .trim_start_matches(char::is_whitespace)
        .to_string();
    if name.is_empty() || matches!(name.as_str(), "." | "..") {
        return None;
    }
    let symlink = permissions.starts_with('l');
    if symlink && let Some((link_name, _)) = name.split_once(" -> ") {
        name = link_name.to_string();
    }
    Some(SftpEntry {
        name,
        permissions: permissions.to_string(),
        size,
        modified: format!("{month} {day} {time_or_year}"),
        directory: permissions.starts_with('d'),
        symlink,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SftpOperation {
    ListHome,
    List(RemotePath),
    CreateDirectory(RemotePath),
    Rename { from: RemotePath, to: RemotePath },
    DeleteItems(Vec<(RemotePath, bool)>),
    Upload { local: PathBuf, remote: RemotePath },
    Download { remote: RemotePath, local: PathBuf },
    UploadDirectory { local: PathBuf, remote: RemotePath },
    DownloadDirectory { remote: RemotePath, local: PathBuf },
}

#[cfg(test)]
impl SftpOperation {
    #[cfg(test)]
    pub fn batch_command(&self) -> anyhow::Result<String> {
        self.batch_command_with_decision(TransferDecision::Overwrite)
    }

    pub fn batch_command_with_decision(
        &self,
        decision: TransferDecision,
    ) -> anyhow::Result<String> {
        Ok(match self {
            Self::UploadDirectory { local, remote } => {
                format!("put -R {} {}", quote_local_path(local)?, remote.quoted())
            }
            Self::DownloadDirectory { remote, local } => {
                format!("get -R {} {}", remote.quoted(), quote_local_path(local)?)
            }
            Self::ListHome => "pwd".into(),
            Self::List(path) => format!("ls -la {}", path.quoted()),
            Self::CreateDirectory(path) => format!("mkdir {}", path.quoted()),
            Self::Rename { from, to } => format!("rename {} {}", from.quoted(), to.quoted()),
            Self::DeleteItems(_) => {
                anyhow::bail!("Recursive deletion requires the native SFTP protocol")
            }
            Self::Upload { local, remote } => {
                let local = canonical_upload_path(local)?;
                let command = if decision == TransferDecision::Resume {
                    "reput"
                } else {
                    "put"
                };
                format!(
                    "{command} {} {}",
                    quote_local_path(&local)?,
                    remote.quoted()
                )
            }
            Self::Download { remote, local } => {
                let local = safe_download_path(local)?;
                let command = if decision == TransferDecision::Resume {
                    "reget"
                } else {
                    "get"
                };
                format!(
                    "{command} {} {}",
                    remote.quoted(),
                    quote_local_path(&local)?
                )
            }
        })
    }
}

#[cfg(test)]
fn canonical_upload_path(path: &Path) -> anyhow::Result<PathBuf> {
    let path = path.canonicalize()?;
    anyhow::ensure!(path.is_file(), "upload source is not a regular file");
    Ok(path)
}

fn safe_download_path(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        path.file_name().is_some(),
        "download destination has no file name"
    );
    anyhow::ensure!(
        !path
            .components()
            .any(|component| component == Component::ParentDir),
        "download destination traversal is not allowed"
    );
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let parent = parent.canonicalize()?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("download destination has no file name"))?;
    let path = parent.join(name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) => anyhow::ensure!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "download destination is not a regular file or is a symbolic link"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(path)
}

#[cfg(test)]
fn quote_local_path(path: &Path) -> anyhow::Result<String> {
    let value = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("local path is not valid UTF-8"))?;
    anyhow::ensure!(
        !value.chars().any(char::is_control),
        "local path contains control characters"
    );
    Ok(quote_batch_argument(value))
}

#[cfg(test)]
fn quote_batch_argument(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
pub fn run_sftp_batch(
    program: &Path,
    arguments: &[String],
    operations: &[SftpOperation],
    timeout: Duration,
) -> anyhow::Result<String> {
    run_sftp_batch_cancellable(
        program,
        arguments,
        operations,
        timeout,
        Arc::new(AtomicBool::new(false)),
    )
}

pub fn run_sftp_batch_cancellable(
    program: &Path,
    arguments: &[String],
    operations: &[SftpOperation],
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
) -> anyhow::Result<String> {
    run_protocol(
        program,
        arguments,
        operations.to_vec(),
        TransferDecision::Overwrite,
        timeout,
        cancelled,
        None,
    )
}

#[cfg(test)]
pub fn run_sftp_operation_cancellable(
    program: &Path,
    arguments: &[String],
    operation: &SftpOperation,
    decision: TransferDecision,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
) -> anyhow::Result<String> {
    run_sftp_operation_with_progress(
        program, arguments, operation, decision, timeout, cancelled, None,
    )
}

pub fn run_sftp_operation_with_progress(
    program: &Path,
    arguments: &[String],
    operation: &SftpOperation,
    decision: TransferDecision,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    progress: Option<Arc<AtomicU64>>,
) -> anyhow::Result<String> {
    run_protocol(
        program,
        arguments,
        vec![operation.clone()],
        decision,
        timeout,
        cancelled,
        progress.map(|bytes| OperationProgress {
            bytes,
            directory: None,
        }),
    )
}

/// Folder state survives retries so Keep Both can safely reuse a root this transfer created.
#[derive(Debug, Default)]
pub struct DirectoryProgress {
    pub bytes: Arc<AtomicU64>,
    pub total_bytes: AtomicU64,
    pub total_files: AtomicU64,
    pub completed_files: AtomicU64,
    pub planned: AtomicBool,
    pub root_created: AtomicBool,
}
struct OperationProgress {
    bytes: Arc<AtomicU64>,
    directory: Option<Arc<DirectoryProgress>>,
}

pub fn run_sftp_directory_with_progress(
    program: &Path,
    arguments: &[String],
    operation: &SftpOperation,
    decision: TransferDecision,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    progress: Arc<DirectoryProgress>,
) -> anyhow::Result<String> {
    run_protocol(
        program,
        arguments,
        vec![operation.clone()],
        decision,
        timeout,
        cancelled,
        Some(OperationProgress {
            bytes: progress.bytes.clone(),
            directory: Some(progress),
        }),
    )
}

struct StopWorker(Arc<AtomicBool>);
impl Drop for StopWorker {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

static ACTIVE_OPERATIONS: AtomicUsize = AtomicUsize::new(0);
struct OperationSlot;
impl OperationSlot {
    fn acquire() -> anyhow::Result<Self> {
        ACTIVE_OPERATIONS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < 16).then_some(count + 1)
            })
            .map_err(|_| {
                anyhow::anyhow!(
                    "SFTP operation limit reached; wait for an active operation to finish"
                )
            })?;
        Ok(Self)
    }
}
impl Drop for OperationSlot {
    fn drop(&mut self) {
        ACTIVE_OPERATIONS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn local_download_destination(directory: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let mut components = Path::new(name).components();
    anyhow::ensure!(
        matches!(components.next(), Some(Component::Normal(component)) if component == std::ffi::OsStr::new(name))
            && components.next().is_none(),
        "filename is not a single local path component"
    );
    #[cfg(windows)]
    {
        anyhow::ensure!(
            !name.contains([':', '<', '>', '"', '|', '?', '*'])
                && !name.chars().any(char::is_control)
                && !name.ends_with(['.', ' '])
                && !crate::storage::windows_reserved_name(name),
            "filename cannot be represented safely on Windows; choose another name"
        );
    }
    Ok(directory.join(name))
}

fn run_protocol(
    program: &Path,
    arguments: &[String],
    operations: Vec<SftpOperation>,
    decision: TransferDecision,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    progress: Option<OperationProgress>,
) -> anyhow::Result<String> {
    let _slot = OperationSlot::acquire()?;
    anyhow::ensure!(!cancelled.load(Ordering::Acquire), "SFTP batch cancelled");
    let mut command = if arguments.first().is_some_and(|argument| argument == "-D") {
        Command::new(
            arguments
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("missing direct SFTP server"))?,
        )
    } else {
        let mut command = Command::new(program);
        command.args([
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oClearAllForwardings=yes",
            "-s",
        ]);
        command.args(arguments);
        command.arg("sftp");
        command
    };
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut group = command.group();
    #[cfg(windows)]
    group.creation_flags(0x08000000); // CREATE_NO_WINDOW; keep SSH in its Job Object.
    let mut child = BatchChild(group.spawn()?);
    let input = child
        .0
        .inner()
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("missing SFTP input"))?;
    let output = child
        .0
        .inner()
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("missing SFTP output"))?;
    let errors = read_batch_output(
        child
            .0
            .inner()
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("missing SFTP errors"))?,
    );
    let (sender, receiver) = mpsc::sync_channel(1);
    let stop_worker = StopWorker(cancelled.clone());
    let worker_cancelled = stop_worker.0.clone();
    std::thread::spawn(move || {
        let result = (|| -> anyhow::Result<String> {
            let mut client = crate::sftp_protocol::Client::new(output, input)?;
            client.set_cancellation(worker_cancelled);
            if let Some(progress) = progress {
                client.set_progress(Some(progress.bytes));
                client.set_directory_progress(progress.directory);
            }
            let mut result = String::new();
            for operation in operations {
                result = client.operation(&operation, decision)?;
            }
            Ok(result)
        })();
        let _ = sender.send(result);
    });
    let deadline =
        Instant::now() + timeout.clamp(Duration::from_secs(1), Duration::from_secs(86400));
    let mut error_output = None;
    loop {
        anyhow::ensure!(!cancelled.load(Ordering::Acquire), "SFTP batch cancelled");
        anyhow::ensure!(Instant::now() < deadline, "SFTP batch timed out");
        poll_batch_output(&errors, &mut error_output)?;
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => {
                anyhow::ensure!(!cancelled.load(Ordering::Acquire), "SFTP batch cancelled");
                return result.map_err(|error| {
                    // The protocol pipe can close before the stderr reader reports
                    // the SSH failure. Never wait indefinitely for inherited pipes.
                    if error_output.is_none() {
                        error_output = errors
                            .recv_timeout(Duration::from_millis(100))
                            .ok()
                            .and_then(Result::ok);
                    }
                    let detail = error_output
                        .as_ref()
                        .map(|bytes| {
                            String::from_utf8_lossy(bytes)
                                .chars()
                                .take(2048)
                                .collect::<String>()
                        })
                        .unwrap_or_default();
                    anyhow::anyhow!("SFTP operation failed: {error}. {detail}")
                });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("SFTP worker stopped unexpectedly")
            }
        }
    }
}

pub fn open_download_file(path: &Path) -> anyhow::Result<fs::File> {
    let safe = safe_download_path(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(0x00200000);
    }
    let file = options.open(safe)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "download target is not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        anyhow::ensure!(metadata.nlink() == 1, "download target is hard linked");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        anyhow::ensure!(
            metadata.file_attributes() & 0x400 == 0,
            "download target is a reparse point"
        );
    }
    fs2::FileExt::try_lock_exclusive(&file)?;
    Ok(file)
}

#[cfg(test)]
pub(crate) fn run_sftp_script_cancellable(
    program: &Path,
    arguments: &[String],
    script: &str,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
) -> anyhow::Result<String> {
    anyhow::ensure!(!cancelled.load(Ordering::Acquire), "SFTP batch cancelled");
    // A regular file avoids a blocking pipe write before cancellation is polled.
    let mut input = tempfile::tempfile()?;
    input.write_all(script.as_bytes())?;
    input.rewind()?;
    let mut child = BatchChild(
        Command::new(program)
            .args(arguments)
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .group_spawn()?,
    );
    let stdout = child
        .0
        .inner()
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("SFTP stdout is unavailable"))?;
    let stderr = child
        .0
        .inner()
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("SFTP stderr is unavailable"))?;
    let receiver = read_batch_output(stdout);
    let error_receiver = read_batch_output(stderr);
    let deadline = Instant::now() + timeout.clamp(Duration::from_secs(1), Duration::from_secs(120));
    let mut output = None;
    let mut error_output = None;
    loop {
        anyhow::ensure!(!cancelled.load(Ordering::Acquire), "SFTP batch cancelled");
        anyhow::ensure!(Instant::now() < deadline, "SFTP batch timed out");
        poll_batch_output(&receiver, &mut output)?;
        poll_batch_output(&error_receiver, &mut error_output)?;
        if let Some(status) = child.0.try_wait()?
            && let (Some(output), Some(error_output)) = (&output, &error_output)
        {
            if !status.success() {
                let detail = String::from_utf8_lossy(error_output);
                anyhow::bail!(
                    "SFTP batch exited with {status}: {}",
                    detail.trim().chars().take(2048).collect::<String>()
                );
            }
            return String::from_utf8(output.clone()).map_err(Into::into);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Every error path must terminate and reap the child, including reader errors.
struct BatchChild(GroupChild);

impl Drop for BatchChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn read_batch_output(
    reader: impl std::io::Read + Send + 'static,
) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let result = reader
            .take(MAX_BATCH_OUTPUT_BYTES + 1)
            .read_to_end(&mut output)
            .map(|_| output);
        let _ = sender.send(result);
    });
    receiver
}

fn poll_batch_output(
    receiver: &mpsc::Receiver<std::io::Result<Vec<u8>>>,
    output: &mut Option<Vec<u8>>,
) -> anyhow::Result<()> {
    if output.is_none() {
        match receiver.try_recv() {
            Ok(result) => {
                let bytes = result?;
                anyhow::ensure!(
                    bytes.len() as u64 <= MAX_BATCH_OUTPUT_BYTES,
                    "SFTP output exceeded the memory limit"
                );
                *output = Some(bytes);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                anyhow::bail!("SFTP output reader closed unexpectedly")
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDecision {
    Overwrite,
    Resume,
    Rename,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferState {
    Queued,
    Running,
    Completed,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct SftpTransfer {
    pub id: u64,
    pub operation: SftpOperation,
    pub download_destination: Option<PathBuf>,
    pub directory_progress: Arc<DirectoryProgress>,
    pub decision: TransferDecision,
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub speed_bytes_per_second: u64,
    pub eta: Option<Duration>,
    pub state: TransferState,
    started: Option<Instant>,
}

#[derive(Default)]
pub struct SftpTransferQueue {
    next_id: u64,
    transfers: VecDeque<SftpTransfer>,
}

fn local_destinations_overlap(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::path::Prefix;
        use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

        let component_key = |component: Component<'_>| -> std::ffi::OsString {
            if let Component::Prefix(prefix) = component {
                match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        return format!("{}:", char::from(drive)).into();
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let mut key = std::ffi::OsString::from(r"\\");
                        key.push(server);
                        key.push(r"\");
                        key.push(share);
                        return key;
                    }
                    _ => {}
                }
            }
            component.as_os_str().to_owned()
        };
        // Reserve case aliases even in case-sensitive directories. Compare whole
        // components so a reservation for "folder" does not also reserve "folder2".
        // Normalize drive/UNC prefixes only for comparison, never for filesystem I/O.
        left.components().zip(right.components()).all(|(a, b)| {
            let a = component_key(a).encode_wide().collect::<Vec<_>>();
            let b = component_key(b).encode_wide().collect::<Vec<_>>();
            let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
                return true; // Fail closed for lengths the Windows API cannot represent.
            };
            // SAFETY: Both buffers remain alive and contain the specified number of UTF-16 units.
            let result = unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) };
            result == CSTR_EQUAL || result == 0
        })
    }
    #[cfg(not(windows))]
    {
        left.starts_with(right) || right.starts_with(left)
    }
}

fn same_transfer_destination(left: &SftpOperation, right: &SftpOperation) -> bool {
    let local = |op: &SftpOperation| match op {
        SftpOperation::Download { local, .. } | SftpOperation::DownloadDirectory { local, .. } => {
            Some(local.clone())
        }
        _ => None,
    };
    let remote = |op: &SftpOperation| match op {
        SftpOperation::Upload { remote, .. } | SftpOperation::UploadDirectory { remote, .. } => {
            Some(remote.clone())
        }
        _ => None,
    };
    // A tree owns its entire destination subtree while it is queued or running.
    if let (Some(a), Some(b)) = (local(left), local(right)) {
        return local_destinations_overlap(&a, &b);
    }
    if let (Some(a), Some(b)) = (remote(left), remote(right)) {
        return a == b
            || a.as_str()
                .starts_with(&format!("{}/", b.as_str().trim_end_matches('/')))
            || b.as_str()
                .starts_with(&format!("{}/", a.as_str().trim_end_matches('/')));
    }
    false
}

pub fn local_directory_target(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !path.components().any(|c| c == Component::ParentDir),
        "directory target contains traversal"
    );
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("directory target has no parent"))?
        .canonicalize()?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("directory target has no name"))?;
    let path = parent.join(name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) => anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "directory target is not a directory or is a symbolic link"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(path)
}

pub fn unique_directory_target(path: &Path) -> anyhow::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("directory target has no parent"))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("directory name is not UTF-8"))?;
    for suffix in 1..=10_000 {
        let candidate = if suffix == 1 {
            path.to_path_buf()
        } else {
            parent.join(format!("{name} ({suffix})"))
        };
        match fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return local_directory_target(&candidate);
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
    }
    anyhow::bail!("could not find an available directory name")
}

impl SftpTransfer {
    fn destination_operation(&self) -> SftpOperation {
        let mut operation = self.operation.clone();
        if let SftpOperation::Download { local, .. } = &mut operation
            && let Some(destination) = &self.download_destination
        {
            *local = destination.clone();
        }
        operation
    }
}

impl SftpTransferQueue {
    #[cfg(test)]
    pub fn enqueue(
        &mut self,
        operation: SftpOperation,
        decision: TransferDecision,
        bytes_total: Option<u64>,
    ) -> anyhow::Result<u64> {
        self.enqueue_with_destination(operation, decision, bytes_total, None)
    }

    pub fn enqueue_with_destination(
        &mut self,
        operation: SftpOperation,
        decision: TransferDecision,
        bytes_total: Option<u64>,
        download_destination: Option<PathBuf>,
    ) -> anyhow::Result<u64> {
        let mut destination_operation = operation.clone();
        if let SftpOperation::Download { local, .. } = &mut destination_operation
            && let Some(destination) = &download_destination
        {
            *local = destination.clone();
        }
        match &operation {
            SftpOperation::Upload { local, .. } => {
                anyhow::ensure!(local.is_file(), "upload source is not a regular file");
            }
            SftpOperation::Download { local, .. } => {
                safe_download_path(local)?;
            }
            SftpOperation::UploadDirectory { local, .. } => {
                let metadata = fs::symlink_metadata(local)?;
                anyhow::ensure!(
                    metadata.is_dir() && !metadata.file_type().is_symlink(),
                    "upload source is not a directory or is a symbolic link"
                );
            }
            SftpOperation::DownloadDirectory { local, .. } => {
                local_directory_target(local)?;
            }
            _ => {}
        }
        anyhow::ensure!(
            !self.transfers.iter().any(|transfer| {
                matches!(
                    transfer.state,
                    TransferState::Queued | TransferState::Running
                ) && same_transfer_destination(
                    &destination_operation,
                    &transfer.destination_operation(),
                )
            }),
            "SFTP destination already has an active transfer"
        );
        while self.transfers.len() >= MAX_TRANSFERS {
            let Some(index) = self.transfers.iter().position(|transfer| {
                matches!(
                    transfer.state,
                    TransferState::Completed | TransferState::Cancelled | TransferState::Failed(_)
                )
            }) else {
                break;
            };
            self.transfers.remove(index);
        }
        anyhow::ensure!(
            self.transfers.len() < MAX_TRANSFERS,
            "SFTP transfer queue is full"
        );
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.transfers.push_back(SftpTransfer {
            id: self.next_id,
            operation,
            download_destination,
            directory_progress: Arc::new(DirectoryProgress::default()),
            decision,
            bytes_done: 0,
            bytes_total,
            speed_bytes_per_second: 0,
            eta: None,
            state: TransferState::Queued,
            started: None,
        });
        Ok(self.next_id)
    }

    pub fn clear_completed(&mut self) {
        self.transfers
            .retain(|transfer| transfer.state != TransferState::Completed);
    }

    pub fn start(&mut self, id: u64, now: Instant) -> bool {
        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return false;
        };
        transfer.state = TransferState::Running;
        transfer.started = Some(now);
        true
    }

    pub fn sync_directory_progress(&mut self, id: u64, now: Instant) {
        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return;
        };
        if !matches!(
            transfer.operation,
            SftpOperation::UploadDirectory { .. } | SftpOperation::DownloadDirectory { .. }
        ) {
            return;
        }
        transfer.bytes_total = transfer
            .directory_progress
            .planned
            .load(Ordering::Acquire)
            .then(|| {
                transfer
                    .directory_progress
                    .total_bytes
                    .load(Ordering::Acquire)
            });
        let bytes = transfer.directory_progress.bytes.load(Ordering::Acquire);
        self.update_progress(id, bytes, now);
    }

    pub fn update_progress(&mut self, id: u64, bytes_done: u64, now: Instant) -> bool {
        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return false;
        };
        transfer.bytes_done = transfer
            .bytes_total
            .map_or(bytes_done, |total| bytes_done.min(total));
        let elapsed = transfer.started.map_or(Duration::ZERO, |started| {
            now.saturating_duration_since(started)
        });
        transfer.speed_bytes_per_second = if elapsed.is_zero() {
            0
        } else {
            (u128::from(transfer.bytes_done) * 1_000 / elapsed.as_millis().max(1))
                .min(u128::from(u64::MAX)) as u64
        };
        transfer.eta = transfer.bytes_total.and_then(|total| {
            (transfer.speed_bytes_per_second > 0).then(|| {
                Duration::from_secs(
                    total.saturating_sub(transfer.bytes_done) / transfer.speed_bytes_per_second,
                )
            })
        });
        true
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return false;
        };
        if matches!(
            transfer.state,
            TransferState::Completed | TransferState::Cancelled
        ) {
            return false;
        }
        transfer.state = TransferState::Cancelled;
        true
    }

    pub fn retry(&mut self, id: u64) -> bool {
        let Some(candidate) = self.transfers.iter().find(|transfer| transfer.id == id) else {
            return false;
        };
        if self.transfers.iter().any(|other| {
            other.id != id
                && matches!(other.state, TransferState::Queued | TransferState::Running)
                && same_transfer_destination(
                    &candidate.destination_operation(),
                    &other.destination_operation(),
                )
        }) {
            return false;
        }

        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return false;
        };
        if !matches!(
            transfer.state,
            TransferState::Failed(_) | TransferState::Cancelled
        ) {
            return false;
        }
        transfer.state = TransferState::Queued;
        transfer.bytes_done = 0;
        transfer.speed_bytes_per_second = 0;
        transfer.eta = None;
        transfer.started = None;
        true
    }

    pub fn complete(&mut self, id: u64, now: Instant) -> bool {
        let Some(total) = self
            .transfers
            .iter()
            .find(|transfer| transfer.id == id)
            .and_then(|transfer| transfer.bytes_total)
        else {
            let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id)
            else {
                return false;
            };
            transfer.state = TransferState::Completed;
            transfer.eta = Some(Duration::ZERO);
            return true;
        };
        self.update_progress(id, total, now);
        if let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) {
            transfer.state = TransferState::Completed;
            transfer.eta = Some(Duration::ZERO);
        }
        true
    }

    pub fn fail(&mut self, id: u64, error: impl Into<String>) -> bool {
        let Some(transfer) = self.transfers.iter_mut().find(|transfer| transfer.id == id) else {
            return false;
        };
        transfer.state = TransferState::Failed(error.into());
        transfer.eta = None;
        true
    }

    pub fn remove_finished(&mut self, id: u64) {
        self.transfers.retain(|transfer| {
            transfer.id != id
                || matches!(
                    transfer.state,
                    TransferState::Running | TransferState::Queued
                )
        });
    }

    pub fn get(&self, id: u64) -> Option<&SftpTransfer> {
        self.transfers.iter().find(|transfer| transfer.id == id)
    }

    pub fn running_count(&self) -> usize {
        self.transfers
            .iter()
            .filter(|transfer| transfer.state == TransferState::Running)
            .count()
    }

    pub fn next_queued_id(&self) -> Option<u64> {
        self.transfers
            .iter()
            .find(|transfer| transfer.state == TransferState::Queued)
            .map(|transfer| transfer.id)
    }

    pub fn transfers(&self) -> &VecDeque<SftpTransfer> {
        &self.transfers
    }
}

pub fn finish_download(
    partial: &Path,
    destination: &Path,
    decision: TransferDecision,
) -> anyhow::Result<()> {
    let partial = safe_download_path(partial)?;
    let destination = safe_download_path(destination)?;
    // FlushFileBuffers requires a writable handle on Windows.
    fs::OpenOptions::new()
        .write(true)
        .open(&partial)?
        .sync_all()?;
    if decision == TransferDecision::Rename {
        // Hard links atomically refuse an existing destination on every platform.
        fs::hard_link(&partial, &destination)?;
        fs::remove_file(&partial)?;
    } else {
        // Persist uses the platform's atomic replacement without deleting the old file first.
        let temporary = tempfile::TempPath::try_from_path(&partial)?;
        temporary.persist(&destination).map_err(|error| {
            let tempfile::PathPersistError { error, path } = error;
            let _ = path.keep();
            error
        })?;
    }
    #[cfg(unix)]
    if let Some(parent) = destination.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

pub fn unique_download_path(path: &Path) -> anyhow::Result<PathBuf> {
    let safe = safe_download_path(path)?;
    if !safe.exists() {
        return Ok(safe);
    }
    let stem = safe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| anyhow::anyhow!("download destination name is not valid UTF-8"))?;
    let extension = safe.extension().and_then(|extension| extension.to_str());
    for suffix in 2..=10_000 {
        let name = extension.map_or_else(
            || format!("{stem} ({suffix})"),
            |extension| format!("{stem} ({suffix}).{extension}"),
        );
        let candidate = safe.with_file_name(name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("could not find an available download name")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_download_queue_reserves_case_aliases_and_subtrees() {
        assert!(local_destinations_overlap(
            Path::new(r"C:\Temp\Folder"),
            Path::new(r"\\?\C:\Temp\FOLDER\file.txt"),
        ));
        assert!(local_destinations_overlap(
            Path::new(r"\\server\share\Folder"),
            Path::new(r"\\?\UNC\SERVER\share\FOLDER\file.txt"),
        ));
        assert!(!local_destinations_overlap(
            Path::new(r"C:\Temp\Folder"),
            Path::new(r"D:\Temp\Folder"),
        ));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let remote = RemotePath::parse("/remote").unwrap();
        let mut queue = SftpTransferQueue::default();
        let first = queue
            .enqueue(
                SftpOperation::DownloadDirectory {
                    remote: remote.clone(),
                    local: root.join("Données"),
                },
                TransferDecision::Overwrite,
                None,
            )
            .unwrap();
        let alias = SftpOperation::DownloadDirectory {
            remote: remote.clone(),
            local: root.join("DONNÉES"),
        };
        assert!(
            queue
                .enqueue(alias.clone(), TransferDecision::Overwrite, None)
                .is_err()
        );
        let child = SftpOperation::Download {
            remote: remote.clone(),
            local: root.join("DONNÉES/file.txt"),
        };
        assert!(same_transfer_destination(
            &queue.get(first).unwrap().operation,
            &child
        ));
        let sibling = SftpOperation::DownloadDirectory {
            remote,
            local: root.join("Données-other"),
        };
        assert!(
            queue
                .enqueue(sibling, TransferDecision::Overwrite, None)
                .is_ok()
        );
        queue.cancel(first);
        let second = queue
            .enqueue(alias, TransferDecision::Overwrite, None)
            .unwrap();
        assert!(!queue.retry(first));
        queue.cancel(second);
        assert!(queue.retry(first));
    }

    #[test]
    fn directory_queue_reserves_subtrees_including_final_download_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        let remote = RemotePath::parse("/remote").unwrap();
        let mut queue = SftpTransferQueue::default();
        let id = queue
            .enqueue_with_destination(
                SftpOperation::Download {
                    remote: remote.clone(),
                    local: root.join("partial"),
                },
                TransferDecision::Rename,
                None,
                Some(folder.join("file")),
            )
            .unwrap();
        let tree = SftpOperation::DownloadDirectory {
            remote,
            local: folder,
        };
        assert!(
            queue
                .enqueue(tree.clone(), TransferDecision::Overwrite, None)
                .is_err()
        );
        queue.cancel(id);
        let tree_id = queue
            .enqueue(tree, TransferDecision::Overwrite, None)
            .unwrap();
        assert!(!queue.retry(id));
        queue.cancel(tree_id);
        assert!(queue.retry(id));
    }

    #[test]
    fn cancelled_transfer_retry_preserves_destination_exclusion() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::write(&source, "data").unwrap();
        let operation = SftpOperation::Upload {
            local: source,
            remote: RemotePath::parse("/target").unwrap(),
        };
        let mut queue = SftpTransferQueue::default();
        let first = queue
            .enqueue(operation.clone(), TransferDecision::Rename, Some(4))
            .unwrap();
        assert!(queue.cancel(first));
        let second = queue
            .enqueue(operation, TransferDecision::Rename, Some(4))
            .unwrap();
        assert!(!queue.retry(first));
        queue.cancel(second);
        assert!(queue.retry(first));
        assert_eq!(queue.get(first).unwrap().state, TransferState::Queued);
    }

    #[test]
    fn local_browser_filters_sorts_and_navigates_directories() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("large.txt"), b"large").unwrap();
        fs::write(root.path().join("small.txt"), b"s").unwrap();
        fs::write(root.path().join(".hidden"), b"h").unwrap();
        let mut browser =
            SftpBrowserState::new("test".into(), "Test".into(), root.path().into()).unwrap();
        assert!(!browser.home_resolved);
        browser.local_entries = read_local_directory(&browser.local_path).unwrap();
        let names = |browser: &SftpBrowserState| {
            visible_local_entries(browser)
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&browser), ["folder", "large.txt", "small.txt"]);
        browser.cycle_sort();
        assert_eq!(names(&browser), ["folder", "small.txt", "large.txt"]);
        browser.toggle_hidden();
        assert!(names(&browser).contains(&".hidden".into()));
        assert!(
            read_local_directory(&browser.local_path.join("folder"))
                .unwrap()
                .is_empty()
        );
        assert!(read_local_directory(&browser.local_path.join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn local_browser_does_not_follow_symlinks() {
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("missing", root.path().join("link")).unwrap();
        let entries = read_local_directory(root.path()).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].symlink);
        assert!(!entries[0].directory);
    }

    #[test]
    fn native_sftp_resolves_initial_directory_before_listing() {
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|path| Path::new(path).is_file());
        let Some(server) = server else {
            return;
        };
        let result = run_sftp_batch(
            Path::new("ssh"),
            &["-D".into(), server.into()],
            &[SftpOperation::ListHome],
            Duration::from_secs(5),
        )
        .unwrap();
        let (path, listing): (String, String) = serde_json::from_str(&result).unwrap();
        // A directly launched subsystem inherits our working directory.
        assert_eq!(
            Path::new(&path),
            std::env::current_dir().unwrap().canonicalize().unwrap()
        );
        let entries: Vec<SftpEntry> = serde_json::from_str(&listing).unwrap();
        assert!(entries.iter().any(|entry| entry.name == "Cargo.toml"));
    }

    #[test]
    fn download_name_cannot_escape_the_chosen_directory() {
        for name in ["../outside", "/absolute", "a/b", ".", ".."] {
            assert!(local_download_destination(Path::new("/safe"), name).is_err());
        }
        #[cfg(windows)]
        for name in [
            "C:\\outside",
            "a:stream",
            "CON",
            "AUX.txt",
            "name.",
            "name ",
            "COM¹.txt",
            "LPT²",
            "com³.log",
            "CON .txt",
            "CONIN$",
            "CONOUT$",
        ] {
            assert!(local_download_destination(Path::new("C:\\safe"), name).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_ssh_cancellation_closes_the_connection_and_reaps_the_job() {
        use std::net::TcpListener;
        use std::os::windows::process::CommandExt as _;
        if Command::new("ssh.exe")
            .arg("-V")
            .creation_flags(0x08000000)
            .output()
            .is_err()
        {
            eprintln!("skipping Windows SSH cancellation: OpenSSH client is not installed");
            return;
        }
        // A loopback peer that never completes key exchange needs no server,
        // credentials, trust changes, firewall rules or external network access.
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let port = listener.local_addr().expect("listener address").port();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let (sender, receiver) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = run_sftp_operation_cancellable(
                Path::new("ssh"),
                &[
                    "-F".into(),
                    "NUL".into(),
                    "-p".into(),
                    port.to_string(),
                    "127.0.0.1".into(),
                ],
                &SftpOperation::List(RemotePath::parse("/").expect("remote path")),
                TransferDecision::Overwrite,
                Duration::from_secs(10),
                worker_cancelled,
            );
            let _ = sender.send(result);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut peer = loop {
            match listener.accept() {
                Ok((peer, _)) => break peer,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "SSH did not connect to the disposable peer"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        cancelled.store(true, Ordering::Release);
        let error = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("cancellation must reap SSH promptly")
            .expect_err("cancelled operation");
        assert!(error.to_string().contains("cancelled"), "{error}");
        worker.join().expect("worker exited");
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("peer timeout");
        let mut banner = Vec::new();
        // EOF proves the child no longer holds the socket open after cancellation.
        if let Err(error) = peer.read_to_end(&mut banner) {
            assert_eq!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset,
                "SSH must close its connection: {error}"
            );
        }
    }

    #[test]
    #[ignore = "requires the isolated SSH harness configuration"]
    fn native_sftp_over_ephemeral_ssh() {
        let config = std::env::var("MUXT_TEST_SSH_CONFIG").expect("isolated SSH configuration");
        let root = tempfile::tempdir().expect("isolated trust store");
        let known_hosts = root.path().join("known_hosts");
        let unknown = vec![
            "-F".into(),
            config.clone(),
            "-oProxyJump=none".into(),
            format!("-oUserKnownHostsFile={}", known_hosts.display()),
            "-oGlobalKnownHostsFile=none".into(),
            "target".into(),
        ];
        // The harness sets accept-new. Native browsing must still require prior trust.
        assert!(
            run_sftp_batch(
                Path::new("ssh"),
                &unknown,
                &[SftpOperation::List(RemotePath::parse("/").unwrap())],
                Duration::from_secs(10),
            )
            .is_err()
        );
        assert!(!known_hosts.exists());
        let args = vec!["-F".into(), config, "target".into()];
        let listing = run_sftp_batch(
            Path::new("ssh"),
            &args,
            &[SftpOperation::List(RemotePath::parse("/").unwrap())],
            Duration::from_secs(10),
        )
        .unwrap();
        let _: Vec<SftpEntry> = serde_json::from_str(&listing).unwrap();
    }

    #[test]
    #[ignore = "requires isolated SSH configuration and a disposable remote directory"]
    fn native_sftp_cross_platform_transfers_over_ssh() {
        let config = std::env::var("MUXT_TEST_SSH_CONFIG").expect("isolated SSH configuration");
        let root = RemotePath::parse(
            &std::env::var("MUXT_TEST_SFTP_ROOT").expect("disposable remote directory"),
        )
        .unwrap();
        let args = vec!["-F".into(), config, "target".into()];
        let run = |operation: SftpOperation, decision| {
            run_sftp_operation_cancellable(
                Path::new("ssh"),
                &args,
                &operation,
                decision,
                Duration::from_secs(30),
                Arc::new(AtomicBool::new(false)),
            )
        };
        let local = tempfile::tempdir().unwrap();
        let source = local.path().join("source '\u{65e5}\u{672c}.bin");
        let destination = local.path().join("download '\u{65e5}\u{672c}.bin");
        let payload: Vec<u8> = (0..262_177).map(|n| (n % 251) as u8).collect();
        fs::write(&source, &payload).unwrap();
        // The harness owns the parent; create a unique child without replacing anything.
        let remote = root
            .join(local.path().file_name().unwrap().to_str().unwrap())
            .unwrap();
        run(
            SftpOperation::CreateDirectory(remote.clone()),
            TransferDecision::Rename,
        )
        .unwrap();
        let file = remote.join("literal '\u{65e5}\u{672c}.bin").unwrap();
        let upload = SftpOperation::Upload {
            local: source.clone(),
            remote: file.clone(),
        };
        run(upload.clone(), TransferDecision::Rename).unwrap();
        assert!(run(upload.clone(), TransferDecision::Rename).is_err());
        let download = SftpOperation::Download {
            remote: file.clone(),
            local: destination.clone(),
        };
        run(download.clone(), TransferDecision::Rename).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), payload);
        fs::write(&destination, &payload[..65_537]).unwrap();
        run(download.clone(), TransferDecision::Resume).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), payload);
        fs::write(&destination, b"mismatched prefix").unwrap();
        assert!(run(download.clone(), TransferDecision::Resume).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"mismatched prefix");
        run(download, TransferDecision::Overwrite).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), payload);
        fs::write(&source, &payload[..65_537]).unwrap();
        run(upload.clone(), TransferDecision::Overwrite).unwrap();
        fs::write(&source, &payload).unwrap();
        run(upload, TransferDecision::Resume).unwrap();
        let renamed = remote.join("renamed.bin").unwrap();
        run(
            SftpOperation::Rename {
                from: file,
                to: renamed.clone(),
            },
            TransferDecision::Rename,
        )
        .unwrap();
        run(
            SftpOperation::Download {
                remote: renamed,
                local: destination.clone(),
            },
            TransferDecision::Overwrite,
        )
        .unwrap();
        assert_eq!(fs::read(&destination).unwrap(), payload);

        let tree = local.path().join("tree");
        fs::create_dir_all(tree.join("empty")).unwrap();
        fs::write(tree.join(".hidden"), &payload).unwrap();
        let remote_tree = remote.join("tree").unwrap();
        run(
            SftpOperation::UploadDirectory {
                local: tree,
                remote: remote_tree.clone(),
            },
            TransferDecision::Rename,
        )
        .unwrap();
        let downloaded_tree = local.path().join("downloaded tree");
        run(
            SftpOperation::DownloadDirectory {
                remote: remote_tree,
                local: downloaded_tree.clone(),
            },
            TransferDecision::Rename,
        )
        .unwrap();
        assert!(downloaded_tree.join("empty").is_dir());
        assert_eq!(fs::read(downloaded_tree.join(".hidden")).unwrap(), payload);
        run(
            SftpOperation::DeleteItems(vec![(remote, true)]),
            TransferDecision::Rename,
        )
        .unwrap();
    }

    #[test]
    fn native_sftp_metadata_conflicts_and_resume_are_safe() {
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|path| Path::new(path).is_file());
        let Some(server) = server else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let local = root.join("local");
        fs::write(&local, b"new content").unwrap();
        let remote_path = root.join("  remote  name\nwith newline");
        fs::write(&remote_path, b"original").unwrap();
        let args = vec!["-D".into(), server.into()];
        let listing = run_sftp_batch(
            Path::new("ssh"),
            &args,
            &[SftpOperation::List(
                RemotePath::parse(root.to_str().unwrap()).unwrap(),
            )],
            Duration::from_secs(5),
        )
        .unwrap();
        let entries: Vec<SftpEntry> = serde_json::from_str(&listing).unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "  remote  name\nwith newline" && entry.size == 8)
        );
        let target = root.join("target");
        fs::write(&target, b"original").unwrap();
        let remote = RemotePath::parse(target.to_str().unwrap()).unwrap();
        for decision in [TransferDecision::Rename, TransferDecision::Resume] {
            let result = run_sftp_operation_cancellable(
                Path::new("ssh"),
                &args,
                &SftpOperation::Upload {
                    local: local.clone(),
                    remote: remote.clone(),
                },
                decision,
                Duration::from_secs(5),
                Arc::new(AtomicBool::new(false)),
            );
            assert!(result.is_err());
            assert_eq!(fs::read(&target).unwrap(), b"original");
        }
        fs::write(&target, b"new").unwrap();
        run_sftp_operation_cancellable(
            Path::new("ssh"),
            &args,
            &SftpOperation::Upload { local, remote },
            TransferDecision::Resume,
            Duration::from_secs(5),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(fs::read(target).unwrap(), b"new content");
    }

    #[cfg(unix)]
    #[test]
    fn batch_timeout_terminates_descendants_holding_output_pipes() {
        let started = Instant::now();
        let error = fake_batch(
            "sleep 30 & exit 0",
            Duration::from_secs(1),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error:#}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn native_sftp_roundtrips_literal_filenames_through_openssh() {
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|path| Path::new(path).is_file());
        let Some(server) = server else {
            eprintln!("OpenSSH sftp-server is unavailable; native SFTP integration was not run");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path().canonicalize().unwrap();
        let source = directory.join("source  [a]*?'quote\".txt");
        let destination = directory.join("remote  [a]*?'quote\".txt");
        let downloaded = directory.join("downloaded.txt");
        fs::write(&source, b"literal content").unwrap();
        let remote = RemotePath::parse(destination.to_str().unwrap()).unwrap();
        let arguments = vec!["-D".into(), server.into()];
        run_sftp_batch(
            Path::new("ssh"),
            &arguments,
            &[
                SftpOperation::Upload {
                    local: source,
                    remote: remote.clone(),
                },
                SftpOperation::Download {
                    local: downloaded.clone(),
                    remote: remote.clone(),
                },
                SftpOperation::DeleteItems(vec![(remote, false)]),
            ],
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(fs::read(downloaded).unwrap(), b"literal content");
        assert!(!destination.exists());
    }

    #[test]
    fn local_batch_paths_reject_control_characters_and_invalid_utf8() {
        assert!(quote_local_path(Path::new("/tmp/a\n!touch injected")).is_err());
        assert!(quote_local_path(Path::new("/tmp/a\rnext")).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let name = std::ffi::OsStr::from_bytes(b"/tmp/invalid\xff");
            assert!(quote_local_path(Path::new(name)).is_err());
        }
    }

    #[test]
    fn progress_does_not_complete_a_transfer_before_process_exit() {
        let mut queue = SftpTransferQueue::default();
        let id = queue
            .enqueue(
                SftpOperation::List(RemotePath::parse("/").unwrap()),
                TransferDecision::Overwrite,
                Some(10),
            )
            .unwrap();
        let now = Instant::now();
        queue.start(id, now);
        queue.update_progress(id, 10, now + Duration::from_secs(1));
        assert_eq!(queue.get(id).unwrap().state, TransferState::Running);
        assert_eq!(queue.running_count(), 1);
        queue.complete(id, now + Duration::from_secs(2));
        assert_eq!(queue.get(id).unwrap().state, TransferState::Completed);
    }

    #[test]
    fn download_commit_preserves_existing_data_on_failure_and_rename_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("original");
        let partial = directory.path().join("partial");
        fs::write(&destination, b"original").unwrap();
        assert!(finish_download(&partial, &destination, TransferDecision::Overwrite).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        fs::write(&partial, b"new").unwrap();
        assert!(finish_download(&partial, &destination, TransferDecision::Rename).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"original");
        assert_eq!(fs::read(&partial).unwrap(), b"new");
        finish_download(&partial, &destination, TransferDecision::Overwrite).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        assert!(!partial.exists());
    }

    #[test]
    fn listing_preserves_internal_and_trailing_filename_spaces() {
        let entries = parse_long_listing(
            "-rw-r--r-- 1 user group 20 Jan 1 12:00 a  b  \n",
            true,
            SftpSort::Name,
        );
        assert_eq!(entries[0].name, "a  b  ");
    }

    #[cfg(unix)]
    #[test]
    fn native_protocol_timeout_and_cancel_terminate_inherited_pipes() {
        use std::os::unix::fs::PermissionsExt as _;
        for cancel in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let program = directory.path().join("server");
            fs::write(&program, "#!/bin/sh\nsleep 20 &\nwait\n").unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            let cancelled = Arc::new(AtomicBool::new(cancel));
            let signal = cancelled.clone();
            // Cancel after startup so the test exercises process cleanup.
            cancelled.store(false, Ordering::Release);
            let timer = cancel.then(|| {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(200));
                    signal.store(true, Ordering::Release);
                })
            });
            let start = Instant::now();
            let error = run_sftp_batch_cancellable(
                &program,
                &["-D".into(), program.to_string_lossy().into_owned()],
                &[SftpOperation::List(RemotePath::parse("/").unwrap())],
                Duration::from_secs(1),
                cancelled,
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(if cancel { "cancelled" } else { "timed out" }),
                "{error}"
            );
            assert!(start.elapsed() < Duration::from_secs(5));
            if let Some(timer) = timer {
                timer.join().unwrap();
            }
        }
    }

    #[cfg(unix)]
    fn fake_batch(
        script: &str,
        timeout: Duration,
        cancelled: Arc<AtomicBool>,
    ) -> anyhow::Result<String> {
        // Execute a stable interpreter rather than a freshly written executable:
        // concurrent fork/exec can briefly inherit the fixture's writable fd and
        // make Linux reject execution with ETXTBSY even after fs::write returns.
        run_sftp_script_cancellable(
            Path::new("/bin/sh"),
            &["-c".into(), script.into()],
            "ls -la /\n",
            timeout,
            cancelled,
        )
    }

    #[cfg(unix)]
    #[test]
    fn batch_captures_fast_exit_output_without_losing_messages() {
        for _ in 0..20 {
            assert_eq!(
                fake_batch(
                    "printf result",
                    Duration::from_secs(5),
                    Arc::new(AtomicBool::new(false))
                )
                .unwrap(),
                "result"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn batch_timeout_still_applies_after_stdout_closes() {
        let now = Instant::now();
        let error = fake_batch(
            "exec 1>&-; exec sleep 10",
            Duration::from_secs(1),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error:#}");
        assert!(now.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn batch_cancellation_still_applies_after_stdout_closes() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let notify = cancelled.clone();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            notify.store(true, Ordering::Release);
        });
        let now = Instant::now();
        let error = fake_batch(
            "exec 1>&-; exec sleep 10",
            Duration::from_secs(10),
            cancelled,
        )
        .unwrap_err();
        timer.join().unwrap();
        assert!(error.to_string().contains("cancelled"));
        assert!(now.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn batch_bounds_both_stdout_and_stderr() {
        for redirect in ["", " >&2"] {
            let script = format!("exec dd if=/dev/zero bs=1048576 count=9{redirect}");
            let error = fake_batch(
                &script,
                Duration::from_secs(5),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap_err();
            assert!(error.to_string().contains("memory limit"), "{error}");
        }
    }

    #[test]
    fn remote_paths_are_absolute_normalized_and_traversal_safe() {
        assert_eq!(
            RemotePath::parse("/srv/./app").unwrap().as_str(),
            "/srv/app"
        );
        assert!(RemotePath::parse("relative").is_err());
        assert!(RemotePath::parse("/srv/../secret").is_err());
        assert!(RemotePath::parse("/srv\nother").is_ok());
        assert!(RemotePath::parse("/srv\0other").is_err());
        let path = RemotePath::parse("/srv/app").unwrap();
        assert_eq!(path.join("logs").unwrap().as_str(), "/srv/app/logs");
        assert_eq!(path.parent().as_str(), "/srv");
        assert!(path.join("../secret").is_err());
        assert_eq!(RemotePath::parse("/").unwrap().parent().as_str(), "/");
    }

    #[test]
    fn long_listing_is_hidden_aware_and_directory_first() {
        let source = "-rw-r--r-- 1 user group 20 Jan 1 12:00 z file\ndrwxr-xr-x 2 user group 64 Jan 2 2026 folder\n-rw------- 1 user group 1 Jan 3 12:00 .secret\n";
        let entries = parse_long_listing(source, false, SftpSort::Name);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "folder");
        assert_eq!(entries[1].name, "z file");
        assert_eq!(entries[1].permissions, "-rw-r--r--");
        assert!(!entries[1].symlink);
    }

    #[test]
    fn long_listing_does_not_follow_or_include_symlink_targets_in_names() {
        let entries = parse_long_listing(
            "lrwxr-xr-x 1 user group 12 Jan 1 12:00 current -> /srv/releases/1\n",
            true,
            SftpSort::Name,
        );
        assert_eq!(entries[0].name, "current");
        assert!(entries[0].symlink);
        assert!(!entries[0].directory);
    }

    #[test]
    fn transfer_queue_tracks_progress_eta_cancel_and_retry() {
        let operation = SftpOperation::List(RemotePath::parse("/").unwrap());
        let mut queue = SftpTransferQueue::default();
        let id = queue
            .enqueue(operation, TransferDecision::Overwrite, Some(1_000))
            .unwrap();
        let started = Instant::now();
        assert!(queue.start(id, started));
        assert!(queue.update_progress(id, 500, started + Duration::from_secs(1)));
        assert_eq!(queue.transfers()[0].speed_bytes_per_second, 500);
        assert_eq!(queue.transfers()[0].eta, Some(Duration::from_secs(1)));
        assert!(queue.cancel(id));
        queue.transfers[0].state = TransferState::Failed("network".into());
        assert!(queue.retry(id));
        assert_eq!(queue.transfers()[0].state, TransferState::Queued);
        assert_eq!(queue.next_queued_id(), Some(id));
        assert_eq!(queue.running_count(), 0);
    }

    #[test]
    fn batch_commands_quote_paths_without_shell_evaluation() {
        let path = RemotePath::parse("/srv/a \"quoted\"").unwrap();
        assert_eq!(
            SftpOperation::List(path).batch_command().unwrap(),
            "ls -la \"/srv/a \\\"quoted\\\"\""
        );
        let local = std::env::current_dir().unwrap().join("Cargo.toml");
        let remote = RemotePath::parse("/upload/Cargo.toml").unwrap();
        assert!(
            SftpOperation::Upload { local, remote }
                .batch_command_with_decision(TransferDecision::Resume)
                .unwrap()
                .starts_with("reput ")
        );
    }

    #[test]
    fn unique_download_names_preserve_extensions() {
        let directory = std::env::temp_dir().join(format!(
            "muxt-sftp-name-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let original = directory.join("archive.tar.gz");
        fs::write(&original, b"existing").unwrap();
        assert_eq!(
            unique_download_path(&original)
                .unwrap()
                .file_name()
                .and_then(|name| name.to_str()),
            Some("archive.tar (2).gz")
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn download_destinations_reject_symbolic_links() {
        use std::os::unix::fs::symlink;

        let directory = std::env::temp_dir().join(format!(
            "muxt-sftp-link-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let target = directory.join("target");
        fs::write(&target, b"protected").unwrap();
        let destination = directory.join("download");
        symlink(&target, &destination).unwrap();
        assert!(safe_download_path(&destination).is_err());
        fs::remove_dir_all(directory).unwrap();
    }
}
