//! Workspace paths, ownership, validation, migration, and atomic storage.
use super::layout::stack_contains_tab;
use super::*;
use fs2::FileExt as _;
use std::fs::OpenOptions;

pub(crate) fn workspace_snapshot_path() -> anyhow::Result<PathBuf> {
    let state_directory = platform_state_directory()?;
    fs::create_dir_all(&state_directory)?;
    Ok(state_directory.join(WORKSPACE_SNAPSHOT_FILE))
}

pub(super) fn independent_window_snapshot_path() -> anyhow::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);
    let directory = platform_state_directory()?.join("windows");
    fs::create_dir_all(&directory)?;
    prune_independent_window_snapshots(&directory, 20);
    let id = NEXT_WINDOW.fetch_add(1, Ordering::Relaxed);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    Ok(directory.join(format!(
        "workspace-{}-{timestamp}-{id}.json",
        std::process::id()
    )))
}

pub(super) fn named_workspace_snapshot_path(id: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        (!cfg!(windows) || !storage::windows_reserved_name(id))
            && !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
        "invalid named workspace id"
    );
    let directory = platform_state_directory()?.join("workspaces");
    fs::create_dir_all(&directory)?;
    Ok(directory.join(format!("{id}.json")))
}

pub(super) fn unique_workspace_id(label: &str, existing: &[NamedWorkspace]) -> String {
    let base = label
        .chars()
        .flat_map(char::to_lowercase)
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(48)
        .collect::<String>();
    let base = if base.is_empty() { "workspace" } else { &base };
    let mut candidate = base.to_string();
    let mut suffix = 2;
    while storage::windows_reserved_name(&candidate)
        || existing
            .iter()
            .any(|workspace| workspace.id.eq_ignore_ascii_case(&candidate))
    {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

pub(super) fn available_workspace_path(
    label: &str,
    existing: &[NamedWorkspace],
) -> anyhow::Result<(String, PathBuf)> {
    let base = unique_workspace_id(label, existing);
    let mut candidate = base.clone();
    // Orphans can remain after a settings conflict or a failed directory sync.
    // This is a name hint only. The write still requires exclusive creation.
    for suffix in 2..=10_000 {
        let path = named_workspace_snapshot_path(&candidate)?;
        if !existing
            .iter()
            .any(|item| item.id.eq_ignore_ascii_case(&candidate))
            && !path.try_exists()?
            && !path.with_extension("json.backup").try_exists()?
        {
            return Ok((candidate, path));
        }
        candidate = format!("{base}-{suffix}");
    }
    anyhow::bail!("no unused workspace name is available")
}

pub(super) fn unix_timestamp_ms() -> u128 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub(super) fn prune_independent_window_snapshots(directory: &Path, retained: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut snapshots = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("workspace-"))
        })
        .filter_map(|path| {
            let modified = path.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect::<Vec<_>>();
    snapshots.sort_by_key(|(modified, _)| *modified);
    let remove_count = snapshots.len().saturating_sub(retained);
    for (_, path) in snapshots.into_iter().take(remove_count) {
        let Ok(lock) = acquire_workspace_lock(&path) else {
            continue;
        };
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("json.backup"));
        // Keep the lock inode stable: another process may already have opened it.
        drop(lock);
    }
}

pub(super) struct WorkspaceLock(fs::File);

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        // Closing alone can leave the lock held by a concurrent fork's copy.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub(super) fn acquire_workspace_lock(snapshot_path: &Path) -> anyhow::Result<WorkspaceLock> {
    let state_directory = snapshot_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("workspace snapshot has no parent directory"))?;
    fs::create_dir_all(state_directory)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(snapshot_path.with_extension("lock"))?;
    file.try_lock_exclusive()
        .map_err(|error| anyhow::anyhow!("snapshot is owned by another process: {error}"))?;
    Ok(WorkspaceLock(file))
}

#[cfg(all(test, unix))]
#[test]
fn workspace_lock_release_does_not_wait_for_duplicated_descriptors() {
    let directory = tempfile::tempdir().expect("test storage");
    let snapshot_path = directory.path().join("workspace.json");
    let owner = acquire_workspace_lock(&snapshot_path).expect("owner lock");
    // A duplicate retains the same lock reference as a child between fork and exec.
    let duplicate = owner.0.try_clone().expect("duplicate descriptor");
    assert!(acquire_workspace_lock(&snapshot_path).is_err());
    drop(owner);

    let replacement = acquire_workspace_lock(&snapshot_path)
        .expect("released ownership must not depend on inherited descriptors closing");
    drop(duplicate);
    assert!(
        acquire_workspace_lock(&snapshot_path).is_err(),
        "closing an old descriptor must not release the new owner's lock"
    );
    drop(replacement);
    assert!(acquire_workspace_lock(&snapshot_path).is_ok());
}

pub(super) fn settings_path() -> anyhow::Result<PathBuf> {
    let state_directory = platform_state_directory()?;
    fs::create_dir_all(&state_directory)?;
    Ok(state_directory.join(SETTINGS_FILE))
}

pub(super) fn platform_state_directory() -> anyhow::Result<PathBuf> {
    if let Some(directory) = std::env::var_os("MUXT_STATE_DIR") {
        return isolated_state_directory(directory);
    }

    #[cfg(test)]
    {
        // GPUI tests construct real workspaces, including loggers and autosave.
        thread_local! {
            static STATE: tempfile::TempDir = tempfile::tempdir().expect("isolated test state");
        }
        Ok(STATE.with(|state| state.path().to_owned()))
    }
    #[cfg(not(test))]
    default_state_directory()
}

#[cfg(not(test))]
fn default_state_directory() -> anyhow::Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA and APPDATA are not set"))?;
        anyhow::ensure!(
            Path::new(&root).is_absolute(),
            "AppData must be an absolute path"
        );
        Ok(PathBuf::from(root).join("muxt"))
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
        anyhow::ensure!(
            Path::new(&home).is_absolute(),
            "HOME must be an absolute path"
        );
        Ok(PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("muxt"))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        unix_state_directory(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
    }
}

/// An explicit state location supports disposable QA and separate local profiles.
fn isolated_state_directory(directory: std::ffi::OsString) -> anyhow::Result<PathBuf> {
    let path = PathBuf::from(directory);
    anyhow::ensure!(
        path.is_absolute(),
        "MUXT_STATE_DIR must be an absolute path"
    );
    Ok(path)
}

#[cfg(test)]
#[test]
fn isolated_state_paths_must_be_absolute() {
    assert!(isolated_state_directory("".into()).is_err());
    assert!(isolated_state_directory("relative-state".into()).is_err());
    let path = std::env::temp_dir().join("muxt-qa-state");
    assert_eq!(
        isolated_state_directory(path.clone().into_os_string()).expect("absolute state"),
        path
    );
}

#[cfg(all(unix, not(target_os = "macos")))]
fn unix_state_directory(
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> anyhow::Result<PathBuf> {
    if let Some(root) = xdg.filter(|root| Path::new(root).is_absolute()) {
        return Ok(PathBuf::from(root).join("muxt"));
    }
    let home = home.ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
    anyhow::ensure!(
        Path::new(&home).is_absolute(),
        "HOME must be an absolute path"
    );
    Ok(PathBuf::from(home).join(".local/state/muxt"))
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod linux_path_tests {
    use super::*;

    #[test]
    fn xdg_state_paths_ignore_relative_values_and_require_absolute_home() {
        assert_eq!(
            unix_state_directory(Some("/tmp/状態".into()), None).expect("absolute XDG"),
            Path::new("/tmp/状態/muxt")
        );
        for xdg in [None, Some("".into()), Some("relative".into())] {
            assert_eq!(
                unix_state_directory(xdg, Some("/home/test".into())).expect("HOME fallback"),
                Path::new("/home/test/.local/state/muxt")
            );
        }
        for home in [None, Some("".into()), Some("relative".into())] {
            assert!(unix_state_directory(None, home).is_err());
        }
    }
}

/// Reserve the snapshot before adding it to the settings index. A stale index
/// must never allow replacement of another window's data or an orphaned file.
pub(super) fn create_workspace_snapshot(
    path: &Path,
    snapshot: &TerminalWorkspaceSnapshot,
) -> anyhow::Result<WorkspaceLock> {
    let lock = acquire_workspace_lock(path)?;
    anyhow::ensure!(
        !path.with_extension("json.backup").try_exists()?,
        "workspace backup already exists"
    );
    validate_workspace_snapshot(snapshot)?;
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    anyhow::ensure!(
        bytes.len() as u64 <= storage::MAX_STATE_BYTES,
        "workspace exceeds the 8 MiB limit"
    );
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing workspace directory"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(lock)
}

pub(super) fn write_workspace_snapshot_to(
    path: &Path,
    snapshot: &TerminalWorkspaceSnapshot,
) -> anyhow::Result<()> {
    validate_workspace_snapshot(snapshot)?;
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    atomic_replace_workspace_file(path, &bytes, |file, bytes| {
        file.write_all(bytes)?;
        file.sync_all()
    })
}

pub(super) fn atomic_replace_workspace_file(
    path: &Path,
    bytes: &[u8],
    write_temporary: impl FnOnce(&mut fs::File, &[u8]) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        bytes.len() as u64 <= storage::MAX_STATE_BYTES,
        "workspace exceeds the 8 MiB limit"
    );
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    write_temporary(temporary.as_file_mut(), bytes)?;
    temporary.persist(path)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn read_workspace_snapshot_from(
    path: &Path,
) -> anyhow::Result<TerminalWorkspaceSnapshot> {
    let backup = path.with_extension("json.backup");
    match decode_workspace_snapshot(path) {
        Ok(snapshot) => Ok(snapshot),
        Err(primary_error) if backup.exists() => decode_workspace_snapshot(&backup).map_err(
            |backup_error| {
                anyhow::anyhow!(
                    "workspace snapshot and backup are invalid: primary: {primary_error}; backup: {backup_error}"
                )
            },
        ),
        Err(error) => Err(error),
    }
}

pub(super) fn decode_workspace_snapshot(path: &Path) -> anyhow::Result<TerminalWorkspaceSnapshot> {
    let mut source: serde_json::Value = serde_json::from_slice(&storage::read_bounded(path)?)?;
    if source.get("version").and_then(serde_json::Value::as_u64) == Some(0) {
        source["version"] = serde_json::Value::from(WORKSPACE_SNAPSHOT_VERSION);
    }
    let snapshot: TerminalWorkspaceSnapshot = serde_json::from_value(source)?;
    validate_workspace_snapshot(&snapshot)?;
    Ok(snapshot)
}

pub(super) fn validate_workspace_snapshot(
    snapshot: &TerminalWorkspaceSnapshot,
) -> anyhow::Result<()> {
    // Leave arithmetic headroom for generated pane/stack identifiers.
    let counter_limit = usize::MAX / 2;
    anyhow::ensure!(
        snapshot.next_pane <= counter_limit && snapshot.next_stack <= counter_limit,
        "workspace identifier counter exceeds the supported range"
    );
    anyhow::ensure!(
        snapshot.panes.len() <= 16,
        "workspace exceeds the 16-pane limit"
    );
    anyhow::ensure!(
        snapshot.version == WORKSPACE_SNAPSHOT_VERSION,
        "unsupported workspace snapshot version {}",
        snapshot.version
    );
    anyhow::ensure!(
        !snapshot.panes.is_empty(),
        "workspace snapshot does not contain panes"
    );

    let mut layout_tabs = Vec::new();
    collect_layout_tab_ids(snapshot.layout.root(), &mut layout_tabs)?;
    let layout_tab_set = layout_tabs
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    anyhow::ensure!(
        layout_tab_set.len() == layout_tabs.len(),
        "workspace snapshot layout contains duplicate tab identifiers"
    );

    let pane_ids = snapshot
        .panes
        .iter()
        .map(|pane| pane.id.as_str())
        .collect::<HashSet<_>>();
    anyhow::ensure!(
        pane_ids.len() == snapshot.panes.len(),
        "workspace snapshot contains duplicate pane identifiers"
    );
    anyhow::ensure!(
        pane_ids == layout_tab_set,
        "workspace snapshot pane identifiers do not match layout tab identifiers"
    );
    anyhow::ensure!(
        snapshot.panes.iter().all(|pane| !pane.id.trim().is_empty()
            && !pane.title.trim().is_empty()
            && !pane.shell.trim().is_empty()
            && (1..=512).contains(&pane.columns)
            && (1..=256).contains(&pane.rows)
            && pane.columns * pane.rows <= 32_768
            && pane
                .id
                .strip_prefix("terminal-")
                .and_then(|suffix| suffix.parse::<usize>().ok())
                .is_none_or(|number| number <= counter_limit)),
        "workspace snapshot contains invalid pane metadata"
    );

    let stack_ids = snapshot.layout.stack_ids();
    let unique_stack_ids = stack_ids.iter().map(AsRef::as_ref).collect::<HashSet<_>>();
    anyhow::ensure!(
        unique_stack_ids.len() == stack_ids.len()
            && unique_stack_ids.iter().all(|id| {
                !id.trim().is_empty()
                    && id
                        .strip_prefix("split-")
                        .and_then(|suffix| suffix.parse::<usize>().ok())
                        .is_none_or(|number| number <= counter_limit)
            }),
        "workspace snapshot contains invalid or duplicate stack identifiers"
    );
    anyhow::ensure!(
        unique_stack_ids.contains(snapshot.active_stack_id.as_str()),
        "workspace snapshot active stack does not exist"
    );
    anyhow::ensure!(
        pane_ids.contains(snapshot.active_pane_id.as_str()),
        "workspace snapshot active pane does not exist"
    );
    anyhow::ensure!(
        stack_contains_tab(
            snapshot.layout.root(),
            &snapshot.active_stack_id,
            &snapshot.active_pane_id,
        ),
        "workspace snapshot active pane is not in the active stack"
    );
    anyhow::ensure!(
        snapshot.terminal_font_size == 0 || (8..=48).contains(&snapshot.terminal_font_size),
        "workspace snapshot contains an invalid terminal font size"
    );
    if let Some(window) = snapshot.window {
        anyhow::ensure!(
            (320..=32_768).contains(&window.width) && (240..=32_768).contains(&window.height),
            "workspace snapshot contains invalid window geometry"
        );
    }
    Ok(())
}

fn collect_layout_tab_ids(node: &DockNode, ids: &mut Vec<String>) -> anyhow::Result<()> {
    match node {
        DockNode::Split { first, second, .. } => {
            collect_layout_tab_ids(first, ids)?;
            collect_layout_tab_ids(second, ids)?;
        }
        DockNode::Tabs(tabs) => {
            anyhow::ensure!(
                tabs.active().is_some(),
                "workspace contains an empty stack or invalid active tab"
            );
            ids.extend(tabs.tabs().iter().map(|tab| tab.id().to_string()));
        }
    }
    Ok(())
}

pub(super) fn current_working_directory() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

pub(super) fn configured_startup_directory(settings: &AppSettings) -> Option<PathBuf> {
    settings
        .startup_directory
        .as_deref()
        .and_then(|path| resolve_project_directory_path(path).ok())
        .or_else(current_working_directory)
}

pub(super) fn resolve_project_directory(input: &str) -> anyhow::Result<PathBuf> {
    let input = input.trim();
    anyhow::ensure!(!input.is_empty(), "directory is empty");
    resolve_project_directory_path(Path::new(input))
}

pub(super) fn resolve_project_directory_path(path: &Path) -> anyhow::Result<PathBuf> {
    let expanded = if path == Path::new("~") {
        platform_home_directory().ok_or_else(|| anyhow::anyhow!("home directory not found"))?
    } else if let Ok(remainder) = path.strip_prefix("~/") {
        platform_home_directory()
            .ok_or_else(|| anyhow::anyhow!("home directory not found"))?
            .join(remainder)
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| anyhow::anyhow!("current directory is unavailable: {error}"))?
            .join(path)
    };
    let canonical = expanded.canonicalize().map_err(|error| {
        anyhow::anyhow!("{} could not be resolved: {error}", expanded.display())
    })?;
    anyhow::ensure!(
        canonical.is_dir(),
        "{} is not a directory",
        canonical.display()
    );
    Ok(canonical)
}
