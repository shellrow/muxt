//! Presentation-independent file selection, sorting, and navigation state.
use super::sftp::{SftpEntry, SftpSort};
use std::collections::{BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Local,
    Remote,
}
impl Side {
    pub fn key(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

pub struct Explorer {
    pub directory: String,
    pub selected: BTreeSet<String>,
    pub cursor: Option<String>,
    anchor: Option<String>,
    pub filter: String,
    pub sort: SftpSort,
    pub descending: bool,
    history: Vec<String>,
    history_index: usize,
    pending_history: Option<usize>,
}
impl Default for Explorer {
    fn default() -> Self {
        Self {
            directory: String::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            filter: String::new(),
            sort: SftpSort::Name,
            descending: false,
            history: Vec::new(),
            history_index: 0,
            pending_history: None,
        }
    }
}
impl Explorer {
    pub fn commit_directory(&mut self, path: String) {
        if let Some(index) = self
            .pending_history
            .take()
            .filter(|index| self.history.get(*index) == Some(&path))
        {
            self.history_index = index;
        } else if self.history.get(self.history_index) != Some(&path) {
            self.history.truncate(self.history_index + 1);
            self.history.push(path.clone());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
            self.history_index = self.history.len() - 1;
        }
        if self.directory != path {
            self.clear_selection();
        }
        self.directory = path;
    }
    pub fn can_back(&self) -> bool {
        self.history_index > 0
    }
    pub fn can_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }
    pub fn history_target(&mut self, forward: bool) -> Option<String> {
        let index = if forward {
            self.history_index.checked_add(1)?
        } else {
            self.history_index.checked_sub(1)?
        };
        let path = self.history.get(index)?.clone();
        self.pending_history = Some(index);
        Some(path)
    }
    pub fn cancel_navigation(&mut self) {
        self.pending_history = None;
    }
    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
    }
    pub fn visible(&self, entries: &[SftpEntry], hidden: bool) -> Vec<SftpEntry> {
        let query = self.filter.to_lowercase();
        let mut entries: Vec<_> = entries
            .iter()
            .filter(|e| {
                (hidden || !e.name.starts_with('.')) && e.name.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        entries.sort_by(|a, b| {
            b.directory.cmp(&a.directory).then_with(|| {
                let order = match self.sort {
                    SftpSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    SftpSort::Size => a.size.cmp(&b.size),
                    SftpSort::Modified => a.modified.cmp(&b.modified),
                }
                .then_with(|| a.name.cmp(&b.name));
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            })
        });
        entries
    }
    pub fn sort_by(&mut self, sort: SftpSort) {
        self.descending = self.sort == sort && !self.descending;
        self.sort = sort;
    }
    pub fn select(&mut self, name: &str, visible: &[SftpEntry], extend: bool, toggle: bool) {
        if extend {
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|name| visible.iter().position(|e| &e.name == name));
            let target = visible.iter().position(|e| e.name == name);
            if let (Some(a), Some(b)) = (anchor, target) {
                if !toggle {
                    self.selected.clear();
                }
                self.selected
                    .extend(visible[a.min(b)..=a.max(b)].iter().map(|e| e.name.clone()));
            } else {
                self.selected.insert(name.into());
                self.anchor = Some(name.into());
            }
        } else if toggle {
            if !self.selected.remove(name) {
                self.selected.insert(name.into());
            }
            self.anchor = Some(name.into());
        } else {
            self.selected.clear();
            self.selected.insert(name.into());
            self.anchor = Some(name.into());
        }
        self.cursor = Some(name.into());
    }
    pub fn retain_visible(&mut self, visible: &[SftpEntry]) {
        let visible: HashSet<_> = visible.iter().map(|entry| entry.name.as_str()).collect();
        self.selected.retain(|name| visible.contains(name.as_str()));
        if self
            .cursor
            .as_ref()
            .is_some_and(|name| !visible.contains(name.as_str()))
        {
            self.cursor = None;
        }
        if self
            .anchor
            .as_ref()
            .is_some_and(|name| !visible.contains(name.as_str()))
        {
            self.anchor = None;
        }
    }
}

pub fn modified_label(value: &str) -> String {
    value
        .parse::<i64>()
        .ok()
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map(|date| {
            let offset = time::UtcOffset::local_offset_at(date).unwrap_or(time::UtcOffset::UTC);
            let local = date.checked_to_offset(offset).unwrap_or(date);
            format!("{} {:02}:{:02}", local.date(), local.hour(), local.minute())
        })
        .unwrap_or_else(|| "—".into())
}

pub enum LocalOperation {
    Create(std::path::PathBuf),
    Rename {
        from: std::path::PathBuf,
        to: std::path::PathBuf,
    },
    Delete(Vec<(std::path::PathBuf, bool)>),
}
pub fn local_child(parent: &std::path::Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    let mut components = std::path::Path::new(name).components();
    anyhow::ensure!(
        matches!(components.next(), Some(std::path::Component::Normal(_)))
            && components.next().is_none()
            && !name.contains('\0')
            && !name.contains('/')
            && !name.contains('\\'),
        "Enter a single file or folder name"
    );
    crate::sftp::local_download_destination(parent, name)
}
pub fn deletion_label(items: impl IntoIterator<Item = (String, bool)>) -> String {
    let items = items.into_iter().collect::<Vec<_>>();
    if let [(name, directory)] = items.as_slice() {
        return format!(
            "{}: {}",
            if *directory { "Folder" } else { "File" },
            name.escape_debug()
        );
    }
    let folders = items.iter().filter(|(_, directory)| *directory).count();
    let files = items.len() - folders;
    match (files, folders) {
        (0, folders) => format!("Selected {folders} folders"),
        (files, 0) => format!("Selected {files} files"),
        (files, folders) => format!(
            "Selected {files} {} and {folders} {}",
            if files == 1 { "file" } else { "files" },
            if folders == 1 { "folder" } else { "folders" }
        ),
    }
}

impl LocalOperation {
    pub fn run(self) -> anyhow::Result<()> {
        match self {
            Self::Create(path) => std::fs::create_dir(path)?,
            Self::Rename { from, to } => {
                if from == to {
                    return Ok(());
                }
                crate::local_files::rename_no_replace(&from, &to)?;
            }
            Self::Delete(paths) => {
                anyhow::ensure!(!paths.is_empty(), "No items selected");
                for (path, directory) in &paths {
                    anyhow::ensure!(
                        path.file_name().is_some() && path.parent().is_some(),
                        "Cannot delete a filesystem root"
                    );
                    let metadata = std::fs::symlink_metadata(path)
                        .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
                    anyhow::ensure!(
                        (metadata.is_dir() && !metadata.is_symlink()) == *directory,
                        "Item type changed since selection: {}",
                        path.display()
                    );
                    anyhow::ensure!(
                        !path
                            .components()
                            .any(|part| part == std::path::Component::ParentDir),
                        "Deletion path contains traversal"
                    );
                }
                for (path, directory) in paths {
                    let result = (|| -> std::io::Result<()> {
                        let metadata = std::fs::symlink_metadata(&path)?;
                        if (metadata.is_dir() && !metadata.is_symlink()) != directory {
                            return Err(std::io::Error::other("Item type changed before deletion"));
                        }
                        #[cfg(windows)]
                        {
                            use std::os::windows::fs::FileTypeExt;
                            // Directory links need RemoveDirectoryW, even when their target is gone.
                            if metadata.file_type().is_symlink_dir() {
                                return std::fs::remove_dir(&path);
                            }
                        }
                        if metadata.is_dir() && !metadata.file_type().is_symlink() {
                            std::fs::remove_dir_all(&path)
                        } else {
                            std::fs::remove_file(&path)
                        }
                    })();
                    result.map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modified_label_formats_local_time_and_handles_missing_timestamps() {
        let wall_time = time::Date::from_calendar_date(2024, time::Month::February, 3)
            .expect("valid date")
            .with_hms(4, 5, 6)
            .expect("valid time");
        let offset =
            time::UtcOffset::local_offset_at(wall_time.assume_utc()).expect("system time zone");
        let timestamp = wall_time.assume_offset(offset).unix_timestamp();
        assert_eq!(modified_label(&timestamp.to_string()), "2024-02-03 04:05");
        assert_eq!(modified_label(""), "—");
        assert_eq!(modified_label(&i64::MAX.to_string()), "—");
    }

    #[cfg(windows)]
    #[test]
    fn windows_local_names_reject_aliases_and_alternate_data_streams() {
        let root = tempfile::tempdir().expect("root");
        for name in [
            "file:stream",
            "CON",
            "NUL.txt",
            "COM1",
            "LPT².log",
            "trailing.",
            "trailing ",
            "a?b",
            "a*b",
            "a|b",
            "a<b",
            "a>b",
            "a\"b",
            "a\u{1}b",
        ] {
            assert!(local_child(root.path(), name).is_err(), "accepted {name:?}");
        }
        let folder = local_child(root.path(), "資料 folder").expect("Unicode name");
        LocalOperation::Create(folder.clone())
            .run()
            .expect("create");
        assert!(folder.is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn windows_local_delete_removes_directory_junction_without_target_contents() {
        let root = tempfile::tempdir().expect("root");
        let target = root.path().join("target");
        std::fs::create_dir(&target).expect("target");
        std::fs::write(target.join("keep.txt"), "preserved").expect("target file");
        let create_junction = |link: &std::path::Path, target: &std::path::Path| {
            let output = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .expect("create junction");
            assert!(output.status.success(), "{output:?}");
        };
        let link = root.path().join("junction");
        create_junction(&link, &target);
        LocalOperation::Delete(vec![(link.clone(), false)])
            .run()
            .expect("delete junction");
        assert!(std::fs::symlink_metadata(&link).is_err());
        create_junction(&link, &root.path().join("missing"));
        LocalOperation::Delete(vec![(link.clone(), false)])
            .run()
            .expect("delete dangling junction");
        assert!(std::fs::symlink_metadata(&link).is_err());
        let folder = root.path().join("folder");
        std::fs::create_dir(&folder).expect("folder");
        create_junction(&folder.join("nested-link"), &target);
        LocalOperation::Delete(vec![(folder.clone(), true)])
            .run()
            .expect("delete folder containing junction");
        assert!(!folder.exists());
        assert_eq!(
            std::fs::read_to_string(target.join("keep.txt")).expect("target retained"),
            "preserved"
        );
    }

    #[test]
    fn deletion_confirmation_identifies_names_and_mixed_counts() {
        assert_eq!(
            deletion_label([("notes.txt".into(), false)]),
            "File: notes.txt"
        );
        assert_eq!(deletion_label([("assets".into(), true)]), "Folder: assets");
        assert_eq!(
            deletion_label([("a".into(), false), ("b".into(), false)]),
            "Selected 2 files"
        );
        assert_eq!(
            deletion_label([("a".into(), true), ("b".into(), true)]),
            "Selected 2 folders"
        );
        assert_eq!(
            deletion_label([("a".into(), false), ("b".into(), true)]),
            "Selected 1 file and 1 folder"
        );
    }

    #[cfg(unix)]
    #[test]
    fn recursive_local_delete_removes_links_without_following_targets() {
        let root = tempfile::tempdir().expect("fixture");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("keep"), "safe").expect("outside file");
        let folder = root.path().join("folder");
        std::fs::create_dir_all(folder.join("nested")).expect("nested folder");
        std::fs::write(folder.join("nested/.hidden"), "remove").expect("hidden file");
        std::os::unix::fs::symlink(outside.path(), folder.join("link")).expect("link");
        let file = root.path().join("other");
        std::fs::write(&file, "remove").expect("file");
        LocalOperation::Delete(vec![(folder.clone(), true), (file.clone(), false)])
            .run()
            .expect("delete selection");
        assert!(!folder.exists());
        assert!(!file.exists());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("keep")).expect("preserved"),
            "safe"
        );
    }

    fn entry(name: &str, directory: bool, size: u64) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            directory,
            size,
            permissions: String::new(),
            modified: "0000000000".into(),
            symlink: false,
        }
    }
    #[test]
    fn sorting_keeps_folders_first_in_both_directions_and_filters_case_insensitively() {
        let mut view = Explorer::default();
        let entries = vec![
            entry("large.txt", false, 10),
            entry("Folder", true, 0),
            entry("small.TXT", false, 1),
            entry(".hidden", false, 0),
        ];
        view.sort_by(SftpSort::Size);
        let visible = view.visible(&entries, false);
        assert_eq!(
            visible.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Folder", "small.TXT", "large.txt"]
        );
        view.sort_by(SftpSort::Size);
        assert_eq!(view.visible(&entries, false)[0].name, "Folder");
        assert_eq!(view.visible(&entries, false)[1].name, "large.txt");
        view.filter = "txt".into();
        assert_eq!(view.visible(&entries, true).len(), 2);
    }
    #[test]
    fn selection_supports_toggle_ranges_and_filter_cleanup() {
        let mut view = Explorer::default();
        let entries = vec![
            entry("a", false, 1),
            entry("b", false, 2),
            entry("c", false, 3),
        ];
        view.select("a", &entries, false, false);
        view.select("c", &entries, true, false);
        assert_eq!(view.selected.len(), 3);
        view.select("b", &entries, false, true);
        assert_eq!(view.selected.len(), 2);
        view.retain_visible(&entries[2..]);
        assert_eq!(
            view.selected.iter().map(String::as_str).collect::<Vec<_>>(),
            ["c"]
        );
        assert!(view.cursor.is_none());
        assert!(view.anchor.is_none());
        view.select("c", &entries, true, false);
        assert_eq!(view.selected.into_iter().collect::<Vec<_>>(), ["c"]);
    }
    #[test]
    fn history_only_commits_successful_navigation_and_discards_forward_branches() {
        let mut view = Explorer::default();
        view.commit_directory("/home".into());
        view.commit_directory("/home/a".into());
        assert_eq!(view.history_target(false).as_deref(), Some("/home"));
        view.cancel_navigation();
        assert_eq!(view.directory, "/home/a");
        let path = view.history_target(false).expect("back");
        view.commit_directory(path);
        assert!(view.can_forward());
        view.commit_directory("/home/b".into());
        assert!(!view.can_forward());
        assert_eq!(view.history_target(false).as_deref(), Some("/home"));
    }
    #[test]
    fn deletion_cannot_expand_a_confirmed_file_into_a_directory_tree() {
        let root = tempfile::tempdir().expect("fixture");
        let path = root.path().join("replaced");
        let file = root.path().join("file");
        std::fs::create_dir(&path).expect("directory");
        std::fs::write(path.join("keep"), "keep").expect("contents");
        std::fs::write(&file, "untouched").expect("file");
        assert!(
            LocalOperation::Delete(vec![(file.clone(), false), (path.clone(), false)])
                .run()
                .is_err()
        );
        assert!(file.exists() && path.join("keep").exists());
    }

    #[test]
    fn local_operations_validate_names_preserve_conflicts_and_delete_recursively() {
        let root = tempfile::tempdir().expect("root");
        for name in [
            "../escape",
            "/absolute",
            ".",
            "..",
            "nested/file",
            "a\\b",
            "",
        ] {
            assert!(local_child(root.path(), name).is_err());
        }
        let folder = local_child(root.path(), "new folder").expect("name");
        LocalOperation::Create(folder.clone())
            .run()
            .expect("create");
        let source = folder.join("source.txt");
        let destination = folder.join("destination.txt");
        std::fs::write(&source, "original").expect("source");
        std::fs::write(&destination, "keep").expect("destination");
        assert!(
            LocalOperation::Rename {
                from: source.clone(),
                to: destination.clone()
            }
            .run()
            .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(destination).expect("preserved"),
            "keep"
        );

        let renamed = root.path().join("renamed.txt");
        LocalOperation::Rename {
            from: source,
            to: renamed.clone(),
        }
        .run()
        .expect("rename");
        LocalOperation::Delete(vec![(renamed.clone(), false)])
            .run()
            .expect("delete");
        assert!(!renamed.exists());
        LocalOperation::Delete(vec![(folder.clone(), true)])
            .run()
            .expect("recursive delete");
        assert!(!folder.exists());
    }
}
