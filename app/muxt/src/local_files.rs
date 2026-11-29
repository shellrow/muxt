//! Local filesystem operations. Paths retain their native encoding end to end.
use super::local_history::{self as history, UndoStep};
use anyhow::{Context as _, bail, ensure};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::SystemTime,
};

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
    pub link: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub readonly: bool,
}
impl Entry {
    fn read(path: PathBuf) -> anyhow::Result<Self> {
        let metadata = fs::symlink_metadata(&path)?;
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut hidden = name.starts_with('.');
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            hidden |= metadata.file_attributes() & 2 != 0;
        }
        #[cfg(not(windows))]
        let _ = &mut hidden;
        Ok(Self {
            directory: metadata.is_dir() || (metadata.is_symlink() && path.is_dir()),
            link: metadata.is_symlink(),
            hidden,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            readonly: metadata.permissions().readonly(),
            path,
            name,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Modified,
    Kind,
}

struct VisibleCache {
    filter: String,
    hidden: bool,
    sort: Sort,
    descending: bool,
    entries: Arc<Vec<Entry>>,
}

#[derive(Default)]
pub struct Directory {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub selected: BTreeSet<PathBuf>,
    pub cursor: Option<PathBuf>,
    anchor: Option<PathBuf>,
    pub filter: String,
    pub sort: Sort,
    pub descending: bool,
    history: Vec<PathBuf>,
    index: usize,
    visible_cache: RefCell<Option<VisibleCache>>,
}
impl Directory {
    pub fn commit(&mut self, path: PathBuf, entries: Vec<Entry>, history: Option<usize>) {
        if self.path != path {
            self.selected.clear();
            self.cursor = None;
            self.anchor = None;
        }
        if let Some(index) = history.filter(|i| self.history.get(*i) == Some(&path)) {
            self.index = index;
        } else if self.history.get(self.index) != Some(&path) {
            self.history.truncate(self.index + 1);
            self.history.push(path.clone());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
            self.index = self.history.len() - 1;
        }
        self.path = path;
        self.replace_entries(entries);
        let live: HashSet<_> = self.entries.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| live.contains(p));
    }
    pub fn history(&self, forward: bool) -> Option<(PathBuf, usize)> {
        let i = if forward {
            self.index.checked_add(1)?
        } else {
            self.index.checked_sub(1)?
        };
        Some((self.history.get(i)?.clone(), i))
    }
    pub fn replace_entries(&mut self, entries: Vec<Entry>) {
        self.entries = entries;
        *self.visible_cache.get_mut() = None;
    }
    pub fn retain_visible(&mut self, entries: &[Entry]) {
        let live: HashSet<_> = entries.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| live.contains(p));
        if self.cursor.as_ref().is_some_and(|p| !live.contains(p)) {
            self.cursor = None;
        }
        if self.anchor.as_ref().is_some_and(|p| !live.contains(p)) {
            self.anchor = None;
        }
    }
    pub fn visible(&self, hidden: bool) -> Arc<Vec<Entry>> {
        if let Some(cache) = self.visible_cache.borrow().as_ref()
            && cache.filter == self.filter
            && cache.hidden == hidden
            && cache.sort == self.sort
            && cache.descending == self.descending
        {
            return cache.entries.clone();
        }
        let query = self.filter.to_lowercase();
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .filter(|e| (hidden || !e.hidden) && e.name.to_lowercase().contains(&query))
            .cloned()
            .collect();
        entries.sort_by(|a, b| {
            b.directory.cmp(&a.directory).then_with(|| {
                let order = match self.sort {
                    Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    Sort::Size => a.size.cmp(&b.size),
                    Sort::Modified => a.modified.cmp(&b.modified),
                    Sort::Kind => a.path.extension().cmp(&b.path.extension()),
                }
                .then_with(|| a.path.cmp(&b.path));
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            })
        });
        let entries = Arc::new(entries);
        *self.visible_cache.borrow_mut() = Some(VisibleCache {
            filter: self.filter.clone(),
            hidden,
            sort: self.sort,
            descending: self.descending,
            entries: entries.clone(),
        });
        entries
    }
    pub fn select(&mut self, path: &Path, entries: &[Entry], extend: bool, toggle: bool) {
        if extend {
            let a = self
                .anchor
                .as_ref()
                .and_then(|p| entries.iter().position(|e| &e.path == p));
            let b = entries.iter().position(|e| e.path == path);
            if let (Some(a), Some(b)) = (a, b) {
                if !toggle {
                    self.selected.clear();
                }
                self.selected
                    .extend(entries[a.min(b)..=a.max(b)].iter().map(|e| e.path.clone()));
            } else {
                self.selected.insert(path.into());
                self.anchor = Some(path.into());
            }
        } else {
            if !toggle {
                self.selected.clear();
            }
            if !toggle || !self.selected.remove(path) {
                self.selected.insert(path.into());
            }
            self.anchor = Some(path.into());
        }
        self.cursor = Some(path.into());
    }
}

pub fn list(path: &Path) -> anyhow::Result<(PathBuf, Vec<Entry>)> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let mut entries = Vec::new();
    for item in fs::read_dir(&path)? {
        ensure!(
            entries.len() < MAX_ENTRIES,
            "Directory exceeds {MAX_ENTRIES} entries"
        );
        let item = item?;
        match Entry::read(item.path()) {
            Ok(entry) => entries.push(entry),
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
            Err(error) => {
                return Err(error.context(format!("Cannot inspect {}", item.path().display())));
            }
        }
    }
    Ok((path, entries))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Stop,
    KeepBoth,
    Skip,
}
impl Conflict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "Stop",
            Self::KeepBoth => "Keep both",
            Self::Skip => "Skip",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Stop => Self::KeepBoth,
            Self::KeepBoth => Self::Skip,
            Self::Skip => Self::Stop,
        }
    }
}
#[derive(Default)]
pub struct Progress {
    pub cancel: AtomicBool,
    pub bytes: AtomicU64,
    pub items: AtomicU64,
    undo: Mutex<Vec<UndoStep>>,
}
impl Progress {
    pub fn take_undo(&self) -> Vec<UndoStep> {
        std::mem::take(&mut *self.undo.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn record(&self, step: UndoStep) {
        self.undo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(step);
    }
    pub(super) fn check(&self) -> anyhow::Result<()> {
        ensure!(
            !self.cancel.load(Ordering::Acquire),
            "Cancelled; completed items remain in place"
        );
        Ok(())
    }
}
#[derive(Clone)]
pub enum Operation {
    Create {
        parent: PathBuf,
        name: String,
        directory: bool,
    },
    Rename {
        from: PathBuf,
        name: String,
    },
    Transfer {
        sources: Vec<PathBuf>,
        destination: PathBuf,
        moving: bool,
        conflict: Conflict,
    },
    /// Move on the same filesystem; copy only when the OS reports a filesystem boundary.
    Drop {
        sources: Vec<PathBuf>,
        destination: PathBuf,
        conflict: Conflict,
    },
    BatchRename {
        sources: Vec<PathBuf>,
        pattern: String,
    },
    Undo(Vec<UndoStep>),
    Trash(Vec<PathBuf>),
}
impl Operation {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Create { .. } => "Create",
            Self::Rename { .. } => "Rename",
            Self::Transfer { moving: true, .. } => "Move",
            Self::Transfer { .. } => "Copy",
            Self::Drop { .. } => "Move (copy across filesystems)",
            Self::BatchRename { .. } => "Batch rename",
            Self::Undo(_) => "Undo",
            Self::Trash(_) => "Move to Trash",
        }
    }
    pub fn run(&self, progress: &Progress) -> anyhow::Result<String> {
        if let Self::Undo(steps) = self {
            *progress.undo.lock().unwrap_or_else(|e| e.into_inner()) = steps.clone();
        }
        progress.check()?;
        let skipped = 0;
        match self {
            Self::Create {
                parent,
                name,
                directory,
            } => {
                let path = local_child(parent, name)?;
                let staging = tempfile::Builder::new()
                    .prefix(".muxt-create-")
                    .tempdir_in(parent)?;
                let staged = staging.path().join("item");
                if *directory {
                    fs::create_dir(&staged)?;
                } else {
                    fs::File::create_new(&staged)?;
                }
                let stamp = history::capture(&staged, progress)?;
                progress.check()?;
                rename_no_replace(&staged, &path)?;
                progress.record(UndoStep::Trash { path, stamp });
                progress.items.fetch_add(1, Ordering::Relaxed);
            }
            Self::Rename { from, name } => {
                let parent = from
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("Cannot rename a root"))?;
                let to = local_child(parent, name)?;
                if from != &to {
                    let stamp = history::identity(from)?;
                    rename_no_replace(from, &to)?;
                    progress.record(UndoStep::Move {
                        from: to,
                        to: from.clone(),
                        stamp,
                    });
                }
                progress.items.fetch_add(1, Ordering::Relaxed);
            }
            Self::Trash(paths) => {
                for path in paths {
                    validate_source(path)?;
                }
                for path in paths {
                    progress.check()?;
                    trash::delete(path).with_context(|| {
                        format!(
                            "Cannot move {} to Trash; nothing is permanently deleted as a fallback",
                            path.display()
                        )
                    })?;
                    progress.items.fetch_add(1, Ordering::Relaxed);
                }
            }
            Self::BatchRename { sources, pattern } => {
                let plan = rename_plan(sources, pattern)?;
                let mut pending = Vec::new();
                for (from, to) in plan {
                    validate_source(&from)?;
                    if from == to {
                        continue;
                    }
                    ensure!(
                        fs::symlink_metadata(&to)
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                        "Rename destination {} already exists or cannot be inspected",
                        to.display()
                    );
                    pending.push((from.clone(), to, history::identity(&from)?));
                }
                for (from, to, stamp) in pending {
                    progress.check()?;
                    ensure!(
                        history::identity(&from)? == stamp,
                        "Rename source changed before the operation"
                    );
                    rename_no_replace(&from, &to)?;
                    progress.record(UndoStep::Move {
                        from: to,
                        to: from,
                        stamp,
                    });
                    progress.items.fetch_add(1, Ordering::Relaxed);
                }
            }
            Self::Undo(steps) => {
                // Check every item before the first inverse mutation, and again at execution.
                for step in steps.iter().rev() {
                    step.verify(progress)?;
                }
                for step in steps.iter().rev() {
                    progress.check()?;
                    step.verify(progress)?;
                    match step {
                        UndoStep::Trash { path, .. } => trash::delete(path)?,
                        UndoStep::Move { from, to, .. } => {
                            move_verified(from, to, progress)?;
                        }
                    }
                    progress
                        .undo
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pop();
                    progress.items.fetch_add(1, Ordering::Relaxed);
                }
            }
            Self::Drop {
                sources,
                destination,
                conflict,
            } => {
                return transfer(
                    sources,
                    destination,
                    *conflict,
                    TransferMode::Drop,
                    progress,
                );
            }
            Self::Transfer {
                sources,
                destination,
                moving,
                conflict,
            } => {
                return transfer(
                    sources,
                    destination,
                    *conflict,
                    if *moving {
                        TransferMode::Move
                    } else {
                        TransferMode::Copy
                    },
                    progress,
                );
            }
        }
        Ok(format!(
            "{} completed · {} items · {skipped} skipped",
            self.label(),
            progress.items.load(Ordering::Relaxed)
        ))
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferMode {
    Copy,
    Move,
    Drop,
}
fn cross_device(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::CrossesDevices)
}
fn stage_copy(
    source: &Path,
    target: &Path,
    progress: &Progress,
) -> anyhow::Result<(tempfile::TempDir, PathBuf, history::Stamp)> {
    let destination = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Destination has no parent"))?;
    let staging = tempfile::Builder::new()
        .prefix(".muxt-copy-")
        .tempdir_in(destination)?;
    let staged = staging.path().join("item");
    let mut count = 0;
    copy_tree(source, &staged, 0, &mut count, progress)?;
    let stamp = history::capture(&staged, progress)?;
    Ok((staging, staged, stamp))
}
/// Cross-filesystem moves retain the original in system Trash after byte-for-byte verification.
fn move_verified(
    source: &Path,
    target: &Path,
    progress: &Progress,
) -> anyhow::Result<history::Stamp> {
    move_verified_with(source, target, progress, |path| {
        trash::delete(path).map_err(anyhow::Error::from)
    })
}
fn move_verified_with(
    source: &Path,
    target: &Path,
    progress: &Progress,
    retire: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<history::Stamp> {
    let before = history::identity(source)?;
    progress.check()?;
    match rename_no_replace(source, target) {
        Ok(()) => Ok(before),
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            let before = history::capture(source, progress)?;
            let (_staging, staged, stamp) = stage_copy(source, target, progress)?;
            ensure!(
                before.digest == stamp.digest && history::capture(source, progress)? == before,
                "Source changed during move; the source was retained"
            );
            progress.check()?;
            rename_no_replace(&staged, target)?;
            // Once committed, cancellation must not interrupt the source-retirement step.
            // No permanent-deletion fallback: if Trash fails both copies remain available.
            retire(source).with_context(|| format!("Copy committed to {}, but the source could not be moved to Trash; both copies were retained", target.display()))?;
            Ok(stamp)
        }
        Err(error) => Err(error.into()),
    }
}
fn transfer(
    sources: &[PathBuf],
    destination: &Path,
    conflict: Conflict,
    mode: TransferMode,
    progress: &Progress,
) -> anyhow::Result<String> {
    ensure!(!sources.is_empty(), "No files selected");
    let destination = destination.canonicalize()?;
    ensure!(destination.is_dir(), "Destination is not a folder");
    for source in sources {
        validate_source(source)?;
        if fs::symlink_metadata(source)?.is_dir() {
            ensure!(
                !destination.starts_with(source.canonicalize()?),
                "Cannot place a folder inside itself"
            );
        }
    }
    let (mut copied, mut moved, mut skipped) = (0, 0, 0);
    for source in sources {
        progress.check()?;
        if mode != TransferMode::Copy
            && source
                .parent()
                .is_some_and(|p| p.canonicalize().is_ok_and(|p| p == destination))
        {
            skipped += 1;
            continue;
        }
        let name = source
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("Missing name"))?;
        let mut target = destination.join(name);
        if fs::symlink_metadata(&target).is_ok() {
            match conflict {
                Conflict::Stop => bail!(
                    "{} already exists; choose Keep both or Skip",
                    target.display()
                ),
                Conflict::Skip => {
                    skipped += 1;
                    continue;
                }
                Conflict::KeepBoth => target = unique_path(&destination, Path::new(name))?,
            }
        }
        let outcome = if mode == TransferMode::Move {
            move_verified(source, &target, progress).map(Some)
        } else if mode == TransferMode::Drop {
            let stamp = history::identity(source)?;
            match rename_no_replace(source, &target).map_err(anyhow::Error::from) {
                Ok(()) => Ok(Some(stamp)),
                Err(error) if cross_device(&error) => Ok(None),
                Err(error) => Err(error),
            }
        } else {
            Ok(None)
        }?;
        if let Some(stamp) = outcome {
            moved += 1;
            progress.record(UndoStep::Move {
                from: target,
                to: source.clone(),
                stamp,
            });
        } else {
            let (_staging, staged, stamp) = stage_copy(source, &target, progress)?;
            progress.check()?;
            rename_no_replace(&staged, &target)?;
            copied += 1;
            progress.record(UndoStep::Trash {
                path: target,
                stamp,
            });
        }
        progress.items.fetch_add(1, Ordering::Relaxed);
    }
    Ok(if mode == TransferMode::Drop {
        format!(
            "Drop completed · {moved} moved · {copied} copied across filesystems · {skipped} skipped"
        )
    } else {
        format!("Transfer completed · {moved} moved · {copied} copied · {skipped} skipped")
    })
}

/// Pure name planning is shared by the preview and mutation preflight.
pub fn rename_plan(sources: &[PathBuf], pattern: &str) -> anyhow::Result<Vec<(PathBuf, PathBuf)>> {
    ensure!(
        !sources.is_empty() && sources.len() <= 1000,
        "Select between 1 and 1,000 items for batch rename"
    );
    ensure!(
        !pattern.is_empty() && pattern.len() <= 1024,
        "Enter a rename pattern up to 1,024 bytes"
    );
    let mut plan = Vec::new();
    let mut targets = HashSet::new();
    for (index, from) in sources.iter().enumerate() {
        let name = from
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow::anyhow!("A selected name cannot be represented as text"))?;
        let stem = from.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
        let ext = from
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let mut result = String::new();
        let mut rest = pattern;
        while let Some(start) = rest.find('{') {
            result.push_str(&rest[..start]);
            rest = &rest[start + 1..];
            let end = rest
                .find('}')
                .ok_or_else(|| anyhow::anyhow!("Unclosed rename token"))?;
            match &rest[..end] {
                "name" => result.push_str(name),
                "stem" => result.push_str(stem),
                "ext" => result.push_str(ext),
                "n" => result.push_str(&(index + 1).to_string()),
                "n:03" => result.push_str(&format!("{:03}", index + 1)),
                token => bail!("Unknown rename token: {{{token}}}"),
            }
            rest = &rest[end + 1..];
        }
        result.push_str(rest);
        let parent = from
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Cannot rename a root"))?;
        let to = local_child(parent, &result)?;
        ensure!(
            targets.insert(to.clone()),
            "The rename pattern produces duplicate destinations"
        );
        plan.push((from.clone(), to));
    }
    Ok(plan)
}

fn local_child(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    ensure!(!name.contains('\0'), "A filename cannot contain NUL");
    // The shared destination validator respects native Windows device-name rules.
    crate::sftp::local_download_destination(parent, name)
}

fn validate_source(path: &Path) -> anyhow::Result<()> {
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Invalid source or filesystem root"
    );
    fs::symlink_metadata(path)?;
    Ok(())
}
fn unique_path(parent: &Path, name: &Path) -> anyhow::Result<PathBuf> {
    for index in 1..10_000 {
        let mut candidate = name.file_stem().unwrap_or_default().to_os_string();
        candidate.push(format!(" (copy {index})"));
        if let Some(ext) = name.extension() {
            candidate.push(".");
            candidate.push(ext);
        }
        let path = parent.join(candidate);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e.into()),
            _ => {}
        }
    }
    bail!("Too many name conflicts")
}
fn copy_tree(
    source: &Path,
    target: &Path,
    depth: usize,
    count: &mut usize,
    progress: &Progress,
) -> anyhow::Result<()> {
    progress.check()?;
    *count += 1;
    ensure!(
        depth <= MAX_DEPTH && *count <= MAX_ENTRIES,
        "Copy tree exceeds traversal limits"
    );
    let metadata = fs::symlink_metadata(source)?;
    // Preserve links without reading their targets, including dangling links.
    if metadata.is_symlink() {
        let link = fs::read_link(source)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(link, target)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
            if metadata.file_type().is_symlink_dir() {
                symlink_dir(link, target)?;
            } else {
                symlink_file(link, target)?;
            }
        }
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &target.join(entry.file_name()),
                depth + 1,
                count,
                progress,
            )?;
        }
        fs::set_permissions(target, metadata.permissions())?;
    } else {
        ensure!(
            metadata.is_file(),
            "Special files cannot be copied: {}",
            source.display()
        );
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000);
        }
        let mut input = options.open(source)?;
        ensure!(
            input.metadata()?.is_file() && !input.metadata()?.is_symlink(),
            "Source changed during copy"
        );
        let before = input.metadata()?;
        let mut output = fs::File::create_new(target)?;
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            progress.check()?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            output.write_all(&buffer[..n])?;
            progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        let after = input.metadata()?;
        ensure!(
            before.len() == after.len() && before.modified().ok() == after.modified().ok(),
            "Source changed during copy"
        );
        output.set_permissions(metadata.permissions())?;
        if let Ok(modified) = metadata.modified() {
            output.set_times(fs::FileTimes::new().set_modified(modified))?;
        }
        output.sync_all()?;
    }
    Ok(())
}

/// Atomic no-replace rename on each supported desktop platform, including directories.
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        #[cfg(target_os = "macos")]
        let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let result = -1;
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        let result = unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0)
        };
        if result != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

pub fn preview(path: &Path) -> anyhow::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    let mut text = format!(
        "{}\n\n{} bytes · {}\n",
        path.display(),
        metadata.len(),
        if metadata.permissions().readonly() {
            "Read only"
        } else {
            "Writable"
        }
    );
    if metadata.is_symlink() {
        return Ok(format!("{text}\nLink → {}", fs::read_link(path)?.display()));
    }
    if metadata.is_dir() {
        return Ok(format!("{text}\nFolder"));
    }
    ensure!(metadata.is_file(), "Preview unavailable for special files");
    let mut bytes = Vec::new();
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Preview source is no longer a regular file"
    );
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > 64 * 1024;
    bytes.truncate(64 * 1024);
    if bytes.contains(&0) {
        text.push_str("\nBinary file; use Open to view in its associated application.");
    } else {
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&bytes));
        if truncated {
            text.push_str("\n\n[Preview limited to 64 KiB]");
        }
    }
    Ok(text)
}

/// Quote literal path arguments for a known shell; never include control bytes.
pub fn shell_paths(paths: &[PathBuf], shell: &str) -> anyhow::Result<String> {
    let shell = shell.trim_end_matches(".exe").to_ascii_lowercase();
    paths.iter().map(|path| {
        let path = path.to_str().ok_or_else(|| anyhow::anyhow!("This path cannot be represented as shell text"))?;
        ensure!(!path.chars().any(char::is_control), "Paths containing control characters cannot be inserted into a terminal");
        match shell.as_str() {
            "sh" | "bash" | "zsh" | "dash" | "ksh" => Ok(format!("'{}'", path.replace('\'', "'\\''"))),
            "pwsh" | "powershell" => Ok(format!("'{}'", path.replace('\'', "''"))),
            "fish" => Ok(format!("'{}'", path.replace('\\', "\\\\").replace('\'', "\\'"))),
            _ => bail!("Path insertion requires sh, bash, zsh, fish, or PowerShell. Use Copy path for this shell."),
        }
    }).collect::<anyhow::Result<Vec<_>>>().map(|paths| paths.join(" "))
}

/// Bounded recursive filename search; symbolic links are displayed but not traversed.
pub fn search(
    root: &Path,
    query: &str,
    hidden: bool,
    cancel: &AtomicBool,
) -> anyhow::Result<Vec<Entry>> {
    ensure!(
        !query.trim().is_empty(),
        "Enter a filename filter before searching subfolders"
    );
    let query = query.to_lowercase();
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    let mut results = Vec::new();
    let mut visited = 0usize;
    while let Some((path, depth)) = pending.pop() {
        ensure!(!cancel.load(Ordering::Acquire), "Search cancelled");
        ensure!(
            depth <= MAX_DEPTH,
            "Search exceeded {MAX_DEPTH} nested folders"
        );
        for item in fs::read_dir(&path)? {
            ensure!(!cancel.load(Ordering::Acquire), "Search cancelled");
            visited += 1;
            ensure!(
                visited <= MAX_ENTRIES,
                "Search exceeded {MAX_ENTRIES} entries; narrow the starting folder"
            );
            let mut entry = Entry::read(item?.path())?;
            if !hidden && entry.hidden {
                continue;
            }
            if entry.directory && !entry.link {
                pending.push((entry.path.clone(), depth + 1));
            }
            if entry.name.to_lowercase().contains(&query) {
                entry.name = entry
                    .path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .into_owned();
                results.push(entry);
            }
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_is_recursive_preserves_conflicts_and_supports_keep_both() {
        let root = tempfile::tempdir().expect("root");
        let root = root.path().canonicalize().expect("canonical");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("nested/empty")).expect("source");
        fs::create_dir(&dst).expect("destination");
        fs::write(src.join("nested/.hidden"), "hello").expect("file");
        let op = |conflict| Operation::Transfer {
            sources: vec![src.clone()],
            destination: dst.clone(),
            moving: false,
            conflict,
        };
        op(Conflict::Stop).run(&Progress::default()).expect("copy");
        assert_eq!(
            fs::read(dst.join("src/nested/.hidden")).expect("read"),
            b"hello"
        );
        assert!(dst.join("src/nested/empty").is_dir());
        assert!(op(Conflict::Stop).run(&Progress::default()).is_err());
        op(Conflict::KeepBoth)
            .run(&Progress::default())
            .expect("keep both");
        assert!(dst.join("src (copy 1)").is_dir());
        assert!(
            op(Conflict::Skip)
                .run(&Progress::default())
                .expect("skip")
                .contains("1 skipped")
        );
    }
    #[test]
    fn rename_never_replaces_files_or_directories() {
        let root = tempfile::tempdir().expect("root");
        let a = root.path().join("a");
        let b = root.path().join("b");
        fs::write(&a, "a").expect("a");
        fs::write(&b, "b").expect("b");
        assert!(rename_no_replace(&a, &b).is_err());
        assert_eq!(fs::read(&b).expect("b"), b"b");
        fs::remove_file(&a).expect("a");
        fs::remove_file(&b).expect("b");
        fs::create_dir(&a).expect("a");
        fs::create_dir(&b).expect("b");
        assert!(rename_no_replace(&a, &b).is_err());
        assert!(a.is_dir());
    }
    #[test]
    fn self_copy_and_cancel_do_not_mutate_destinations() {
        let root = tempfile::tempdir().expect("root");
        let root = root.path().canonicalize().expect("canonical");
        let op = Operation::Transfer {
            sources: vec![root.clone()],
            destination: root.clone(),
            moving: false,
            conflict: Conflict::KeepBoth,
        };
        assert!(op.run(&Progress::default()).is_err());
        let p = Progress::default();
        p.cancel.store(true, Ordering::Release);
        assert!(
            Operation::Create {
                parent: root.clone(),
                name: "no".into(),
                directory: false
            }
            .run(&p)
            .is_err()
        );
        assert!(!root.join("no").exists());
    }
    #[cfg(unix)]
    #[test]
    fn native_names_are_distinct_and_links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().expect("root");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStringExt;
            for byte in [0xfe, 0xff] {
                fs::write(
                    root.path().join(std::ffi::OsString::from_vec(vec![byte])),
                    "x",
                )
                .expect("native name");
            }
            let (_, entries) = list(root.path()).expect("list");
            assert_eq!(entries.len(), 2);
            assert_ne!(entries[0].path, entries[1].path);
        }
        let source = root.path().join("source");
        fs::create_dir(&source).expect("source");
        symlink(root.path(), source.join("loop")).expect("symlink");
        let dest = root.path().join("dest");
        fs::create_dir(&dest).expect("dest");
        Operation::Transfer {
            sources: vec![source],
            destination: dest.clone(),
            moving: false,
            conflict: Conflict::Stop,
        }
        .run(&Progress::default())
        .expect("copy link without traversal");
        assert_eq!(
            fs::read_link(dest.join("source/loop")).expect("preserved link"),
            root.path()
        );
    }
    #[test]
    fn filtering_discards_hidden_selection_anchors() {
        let root = tempfile::tempdir().expect("root");
        for name in ["a", "b", "c"] {
            fs::write(root.path().join(name), name).expect("fixture");
        }
        let (path, entries) = list(root.path()).expect("list");
        let mut state = Directory::default();
        state.commit(path, entries, None);
        let all = state.visible(false);
        state.select(&all[0].path, &all, false, false);
        state.filter = "c".into();
        let filtered = state.visible(false);
        state.retain_visible(&filtered);
        assert!(state.selected.is_empty());
        assert!(state.cursor.is_none());
        assert!(state.anchor.is_none());
        state.filter.clear();
        let all = state.visible(false);
        state.select(&all[2].path, &all, true, false);
        assert_eq!(state.selected.len(), 1);
    }

    #[test]
    fn history_and_selection_follow_paths() {
        let root = tempfile::tempdir().expect("root");
        fs::write(root.path().join("a"), "a").expect("a");
        fs::write(root.path().join("b"), "b").expect("b");
        let (path, entries) = list(root.path()).expect("list");
        let mut state = Directory::default();
        state.commit(path.clone(), entries, None);
        let visible = state.visible(false);
        state.select(&visible[0].path, &visible, false, false);
        state.select(&visible[1].path, &visible, true, false);
        assert_eq!(state.selected.len(), 2);
        state.commit(path.join("other"), vec![], None);
        assert!(state.selected.is_empty());
        let (back, index) = state.history(false).expect("back");
        state.commit(back, vec![], Some(index));
        assert!(state.history(true).is_some());
    }
}

#[cfg(test)]
mod additional_tests {
    use super::*;
    #[test]
    fn shell_arguments_are_literal_and_control_characters_are_rejected() {
        let path = PathBuf::from("/tmp/a'b $(touch hacked); file.txt");
        assert_eq!(
            shell_paths(std::slice::from_ref(&path), "bash").expect("bash"),
            "'/tmp/a'\\''b $(touch hacked); file.txt'"
        );
        assert_eq!(
            shell_paths(std::slice::from_ref(&path), "pwsh.exe").expect("powershell"),
            "'/tmp/a''b $(touch hacked); file.txt'"
        );
        assert!(shell_paths(&[PathBuf::from("/tmp/evil\ncommand")], "zsh").is_err());
        assert!(shell_paths(&[path], "cmd.exe").is_err());
    }
    #[test]
    fn recursive_search_respects_hidden_files_and_cancellation() {
        let root = tempfile::tempdir().expect("root");
        fs::create_dir_all(root.path().join("src/nested")).expect("nested");
        fs::create_dir(root.path().join(".hidden")).expect("hidden");
        fs::write(root.path().join("src/nested/README.md"), "text").expect("text");
        fs::write(root.path().join(".hidden/readme"), "hidden").expect("hidden");
        let cancel = AtomicBool::new(false);
        let results = search(root.path(), "readme", false, &cancel).expect("search");
        assert_eq!(results.len(), 1);
        assert!(results[0].name.contains("nested"));
        assert_eq!(
            search(root.path(), "readme", true, &cancel)
                .expect("hidden")
                .len(),
            2
        );
        cancel.store(true, Ordering::Release);
        assert!(search(root.path(), "readme", true, &cancel).is_err());
    }
    #[test]
    fn previews_are_bounded_and_binary_data_is_not_rendered_as_text() {
        let root = tempfile::tempdir().expect("root");
        let file = root.path().join("text");
        fs::write(&file, vec![b'x'; 100_000]).expect("text");
        let text = preview(&file).expect("preview");
        assert!(text.contains("limited to 64 KiB"));
        assert!(text.len() < 66_000);
        fs::write(&file, b"\0binary").expect("binary");
        assert!(
            preview(&file)
                .expect("binary preview")
                .contains("Binary file")
        );
    }
    #[test]
    fn move_is_non_destructive_on_collision_and_create_is_exclusive() {
        let root = tempfile::tempdir().expect("root");
        let root = root.path().canonicalize().expect("canonical");
        let source = root.join("item");
        let dest = root.join("dest");
        fs::create_dir(&dest).expect("dest");
        fs::write(&source, "source").expect("source");
        fs::write(dest.join("item"), "keep").expect("target");
        assert!(
            Operation::Transfer {
                sources: vec![source.clone()],
                destination: dest.clone(),
                moving: true,
                conflict: Conflict::Stop
            }
            .run(&Progress::default())
            .is_err()
        );
        assert_eq!(fs::read(&source).expect("source retained"), b"source");
        assert_eq!(
            fs::read(dest.join("item")).expect("target retained"),
            b"keep"
        );
        assert!(
            Operation::Create {
                parent: root.clone(),
                name: "item".into(),
                directory: false
            }
            .run(&Progress::default())
            .is_err()
        );
        Operation::Transfer {
            sources: vec![source.clone()],
            destination: dest.clone(),
            moving: true,
            conflict: Conflict::KeepBoth,
        }
        .run(&Progress::default())
        .expect("move");
        assert!(!source.exists());
        assert_eq!(
            fs::read(dest.join("item (copy 1)")).expect("moved"),
            b"source"
        );
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn drop_copies_across_filesystems_when_a_second_volume_is_available() {
        use std::os::unix::fs::MetadataExt;
        let source_root = tempfile::tempdir().expect("source fixture");
        let destination_root = tempfile::tempdir_in(std::env::current_dir().expect("workspace"))
            .expect("destination fixture");
        if fs::metadata(source_root.path())
            .expect("source volume")
            .dev()
            == fs::metadata(destination_root.path())
                .expect("destination volume")
                .dev()
        {
            eprintln!("Cross-filesystem scenario unavailable: fixtures are on the same volume");
            return;
        }
        let source = source_root.path().join("cross-volume.md");
        fs::write(&source, "retain original").expect("source file");
        let result = Operation::Drop {
            sources: vec![source.clone()],
            destination: destination_root.path().into(),
            conflict: Conflict::Stop,
        }
        .run(&Progress::default())
        .expect("cross-filesystem drop");
        assert!(result.contains("1 copied across filesystems"));
        assert_eq!(
            fs::read(&source).expect("source retained"),
            b"retain original"
        );
        assert_eq!(
            fs::read(destination_root.path().join("cross-volume.md")).expect("copy"),
            b"retain original"
        );
    }

    #[test]
    fn dropping_in_original_directory_does_not_conflict_or_duplicate() {
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path().canonicalize().expect("root");
        let source = root.join("test.md");
        fs::write(&source, "keep").expect("source");
        for conflict in [Conflict::Stop, Conflict::KeepBoth, Conflict::Skip] {
            let result = Operation::Drop {
                sources: vec![source.clone()],
                destination: root.clone(),
                conflict,
            }
            .run(&Progress::default())
            .expect("no-op");
            assert!(result.contains("1 skipped"));
        }
        assert_eq!(fs::read(source).expect("source intact"), b"keep");
        assert_eq!(fs::read_dir(root).expect("listing").count(), 1);
    }

    #[test]
    fn folder_drop_preserves_real_conflicts_and_rejects_recursive_moves() {
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path().canonicalize().expect("root");
        let folder = root.join("test");
        fs::create_dir(&folder).expect("folder");
        let source = root.join("test.md");
        fs::write(&source, "source").expect("source");
        fs::write(folder.join("test.md"), "keep").expect("target");
        assert!(
            Operation::Drop {
                sources: vec![source.clone()],
                destination: folder.clone(),
                conflict: Conflict::Stop
            }
            .run(&Progress::default())
            .is_err()
        );
        assert_eq!(fs::read(source).expect("source"), b"source");
        assert_eq!(fs::read(folder.join("test.md")).expect("target"), b"keep");
        assert!(
            Operation::Drop {
                sources: vec![folder.clone()],
                destination: folder,
                conflict: Conflict::KeepBoth
            }
            .run(&Progress::default())
            .is_err()
        );
    }
}

/// Decode supported raster images off the UI thread with bounded input and dimensions.
pub fn image_preview(path: &Path) -> anyhow::Result<Option<(Vec<u8>, u32, u32)>> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    ) {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !metadata.is_symlink(),
        "Image preview requires a regular file"
    );
    ensure!(
        metadata.len() <= 16 * 1024 * 1024,
        "Image preview input is limited to 16 MiB"
    );
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && !opened.is_symlink(),
        "Image changed before preview"
    );
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16 * 1024 * 1024,
        "Image grew beyond the preview limit"
    );
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    use image::ImageDecoder as _;
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    ensure!(
        u64::from(width) * u64::from(height) <= 16_777_216,
        "Image preview is limited to 16 megapixels"
    );
    let decoded = image::DynamicImage::from_decoder(decoder)?;
    let thumbnail = decoded.thumbnail(1024, 1024);
    let mut png = std::io::Cursor::new(Vec::new());
    thumbnail.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(Some((png.into_inner(), width, height)))
}

#[cfg(test)]
mod refinement_tests {
    use super::*;

    #[test]
    fn batch_rename_preview_and_undo_round_trip() {
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let sources = ["日本語.txt", "literal{n}.txt"].map(|name| root.path().join(name));
        for source in &sources {
            fs::write(
                source,
                source
                    .file_name()
                    .expect("fixture operation succeeds")
                    .as_encoded_bytes(),
            )
            .expect("fixture operation succeeds");
        }
        let plan =
            rename_plan(&sources, "{n:03}-{stem}.{ext}").expect("fixture operation succeeds");
        assert_eq!(
            plan[0].1.file_name().expect("fixture operation succeeds"),
            "001-日本語.txt"
        );
        assert_eq!(
            plan[1].1.file_name().expect("fixture operation succeeds"),
            "002-literal{n}.txt"
        );
        assert!(rename_plan(&sources, "same.txt").is_err());
        assert!(rename_plan(&sources, "../{name}").is_err());
        assert!(rename_plan(&sources, "{unknown}").is_err());
        let progress = Progress::default();
        Operation::BatchRename {
            sources: sources.to_vec(),
            pattern: "{n:03}-{stem}.{ext}".into(),
        }
        .run(&progress)
        .expect("fixture operation succeeds");
        assert!(sources.iter().all(|path| !path.exists()));
        let undo = Progress::default();
        Operation::Undo(progress.take_undo())
            .run(&undo)
            .expect("fixture operation succeeds");
        assert!(undo.take_undo().is_empty());
        for source in &sources {
            assert_eq!(
                fs::read(source).expect("fixture operation succeeds"),
                source
                    .file_name()
                    .expect("fixture operation succeeds")
                    .as_encoded_bytes()
            );
        }
    }

    #[test]
    fn batch_collision_is_detected_before_any_rename() {
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let a = root.path().join("a");
        let b = root.path().join("b");
        fs::write(&a, "a").expect("fixture operation succeeds");
        fs::write(&b, "b").expect("fixture operation succeeds");
        fs::write(root.path().join("2"), "existing").expect("fixture operation succeeds");
        let progress = Progress::default();
        assert!(
            Operation::BatchRename {
                sources: vec![a.clone(), b.clone()],
                pattern: "{n}".into()
            }
            .run(&progress)
            .is_err()
        );
        assert!(a.exists() && b.exists());
        assert!(!root.path().join("1").exists());
        assert!(progress.take_undo().is_empty());
    }

    #[test]
    fn undo_preserves_edits_conflicts_and_cancelled_history() {
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&destination).expect("fixture operation succeeds");
        fs::write(&source, "original").expect("fixture operation succeeds");
        let progress = Progress::default();
        Operation::Transfer {
            sources: vec![source.clone()],
            destination: destination.clone(),
            moving: false,
            conflict: Conflict::Stop,
        }
        .run(&progress)
        .expect("fixture operation succeeds");
        let steps = progress.take_undo();
        steps[0]
            .verify(&Progress::default())
            .expect("fixture operation succeeds");
        fs::write(destination.join("source"), "user edits").expect("fixture operation succeeds");
        let undo = Progress::default();
        assert!(Operation::Undo(steps).run(&undo).is_err());
        assert_eq!(undo.take_undo().len(), 1);
        assert_eq!(
            fs::read(destination.join("source")).expect("fixture operation succeeds"),
            b"user edits"
        );
        let progress = Progress::default();
        Operation::Rename {
            from: source.clone(),
            name: "renamed".into(),
        }
        .run(&progress)
        .expect("fixture operation succeeds");
        fs::write(&source, "new file").expect("fixture operation succeeds");
        let steps = progress.take_undo();
        let undo = Progress::default();
        assert!(Operation::Undo(steps.clone()).run(&undo).is_err());
        assert_eq!(
            fs::read(&source).expect("fixture operation succeeds"),
            b"new file"
        );
        assert_eq!(
            fs::read(root.path().join("renamed")).expect("fixture operation succeeds"),
            b"original"
        );
        let cancelled = Progress::default();
        cancelled.cancel.store(true, Ordering::Release);
        assert!(Operation::Undo(steps).run(&cancelled).is_err());
        assert_eq!(cancelled.take_undo().len(), 1);
    }

    #[test]
    fn partial_transfers_keep_completed_items_in_history() {
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let destination = root.path().join("destination");
        fs::create_dir(&destination).expect("fixture operation succeeds");
        let a = root.path().join("a");
        let b = root.path().join("b");
        fs::write(&a, "a").expect("fixture operation succeeds");
        fs::write(&b, "b").expect("fixture operation succeeds");
        fs::write(destination.join("b"), "existing").expect("fixture operation succeeds");
        let progress = Progress::default();
        assert!(
            Operation::Transfer {
                sources: vec![a.clone(), b.clone()],
                destination: destination.clone(),
                moving: true,
                conflict: Conflict::Stop
            }
            .run(&progress)
            .is_err()
        );
        let steps = progress.take_undo();
        assert_eq!(steps.len(), 1);
        Operation::Undo(steps)
            .run(&Progress::default())
            .expect("fixture operation succeeds");
        assert!(a.exists() && b.exists());
        assert_eq!(
            fs::read(destination.join("b")).expect("fixture operation succeeds"),
            b"existing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cross_volume_move_verifies_copy_and_retains_both_on_retirement_failure() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let destination =
            tempfile::tempdir_in(std::env::current_dir().expect("fixture operation succeeds"))
                .expect("fixture operation succeeds");
        if fs::metadata(root.path())
            .expect("fixture operation succeeds")
            .dev()
            == fs::metadata(destination.path())
                .expect("fixture operation succeeds")
                .dev()
        {
            eprintln!("Cross-filesystem scenario unavailable: fixtures are on the same volume");
            return;
        }
        let source = root.path().join("source");
        fs::create_dir(&source).expect("fixture operation succeeds");
        fs::create_dir(source.join("empty")).expect("fixture operation succeeds");
        fs::write(source.join(".hidden"), "verified bytes").expect("fixture operation succeeds");
        std::os::unix::fs::symlink(".hidden", source.join("link"))
            .expect("fixture operation succeeds");
        let target = destination.path().join("target");
        let backup = root.path().join("retired");
        let stamp = move_verified_with(&source, &target, &Progress::default(), |path| {
            assert_eq!(fs::read(target.join(".hidden"))?, b"verified bytes");
            fs::rename(path, &backup)?;
            Ok(())
        })
        .expect("fixture operation succeeds");
        assert!(!source.exists() && backup.exists());
        assert!(target.join("empty").is_dir());
        assert_eq!(
            fs::read_link(target.join("link")).expect("fixture operation succeeds"),
            Path::new(".hidden")
        );
        assert_eq!(
            history::capture(&target, &Progress::default()).expect("fixture operation succeeds"),
            stamp
        );
        let failed = destination.path().join("failed-retirement");
        let error = move_verified_with(&backup, &failed, &Progress::default(), |_| {
            anyhow::bail!("Trash unavailable")
        })
        .expect_err("operation must fail");
        assert!(format!("{error:#}").contains("both copies were retained"));
        assert!(backup.exists() && failed.exists());
    }

    #[test]
    fn raster_preview_is_bounded_and_rejects_invalid_inputs() {
        let root = tempfile::tempdir().expect("fixture operation succeeds");
        let path = root.path().join("preview.png");
        image::RgbaImage::new(2048, 32)
            .save(&path)
            .expect("fixture operation succeeds");
        let (png, width, height) = image_preview(&path)
            .expect("fixture operation succeeds")
            .expect("fixture operation succeeds");
        assert_eq!((width, height), (2048, 32));
        let thumbnail = image::load_from_memory(&png).expect("fixture operation succeeds");
        assert_eq!((thumbnail.width(), thumbnail.height()), (1024, 16));
        fs::write(&path, b"invalid").expect("fixture operation succeeds");
        assert!(image_preview(&path).is_err());
        fs::File::create(&path)
            .expect("fixture operation succeeds")
            .set_len(16 * 1024 * 1024 + 1)
            .expect("fixture operation succeeds");
        assert!(image_preview(&path).is_err());
        assert!(
            image_preview(&root.path().join("unsupported.pdf"))
                .expect("fixture operation succeeds")
                .is_none()
        );
        #[cfg(unix)]
        {
            let link = root.path().join("link.png");
            std::os::unix::fs::symlink(&path, &link).expect("fixture operation succeeds");
            assert!(image_preview(&link).is_err());
        }
    }
}
