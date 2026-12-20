use super::*;
use crate::workspace::dispatch::command_is_available;
use crate::workspace::layout::normalize_legacy_split_ratios;
use crate::workspace::render::accessible_terminal_text;
use crate::workspace::snapshots::pane_snapshot;
use crate::workspace::workspace_storage::{
    acquire_workspace_lock, atomic_replace_workspace_file, available_workspace_path,
    create_workspace_snapshot, decode_workspace_snapshot, named_workspace_snapshot_path,
    prune_independent_window_snapshots, read_workspace_snapshot_from, resolve_project_directory,
    unique_workspace_id, validate_workspace_snapshot, write_workspace_snapshot_to,
};

fn sample_snapshot() -> TerminalWorkspaceSnapshot {
    TerminalWorkspaceSnapshot {
        version: WORKSPACE_SNAPSHOT_VERSION,
        layout: DockLayout::new(DockNode::Tabs(DockTabs::new(
            "main",
            vec![DockTab::new("terminal-1", "Terminal 1", "default")],
        ))),
        panes: vec![TerminalPaneSnapshot {
            id: "terminal-1".to_string(),
            title: "Terminal 1".to_string(),
            custom_title: false,
            shell: "default".to_string(),
            working_directory: Some(PathBuf::from("/tmp")),
            columns: 120,
            rows: 32,
            lifecycle: TerminalPaneLifecycleSnapshot::Running,
            dirty: true,
            busy: false,
        }],
        active_stack_id: "main".to_string(),
        active_pane_id: "terminal-1".to_string(),
        next_pane: 2,
        next_stack: 2,
        window: Some(WindowSnapshot {
            x: 100,
            y: 80,
            width: 1280,
            height: 760,
            state: WindowSnapshotState::Windowed,
        }),
        navigator_visible: false,
        navigator_width: DEFAULT_NAVIGATOR_WIDTH,
        navigator_collapsed: false,
        pane_zoomed: false,
        terminal_font_size: 14,
        search_options: WorkspaceSearchOptions::default(),
    }
}

#[test]
fn workspace_snapshot_roundtrips_layout_and_pane_metadata() {
    let snapshot = sample_snapshot();
    validate_workspace_snapshot(&snapshot).expect("snapshot should be valid");

    let json =
        serde_json::to_string(&snapshot).expect("workspace snapshot should serialize to JSON");
    let restored: TerminalWorkspaceSnapshot =
        serde_json::from_str(&json).expect("workspace snapshot should deserialize from JSON");

    assert_eq!(restored, snapshot);
    assert_eq!(restored.layout.tab_count(), 1);
    assert_eq!(
        restored.panes[0].working_directory,
        Some(PathBuf::from("/tmp"))
    );
}

#[test]
fn workspace_snapshot_rejects_unrepresentable_geometry_and_counters() {
    for (columns, rows) in [(513, 24), (96, 257), (512, 256)] {
        let mut snapshot = sample_snapshot();
        snapshot.panes[0].columns = columns;
        snapshot.panes[0].rows = rows;
        assert!(validate_workspace_snapshot(&snapshot).is_err());
    }
    let mut snapshot = sample_snapshot();
    snapshot.next_pane = usize::MAX;
    assert!(validate_workspace_snapshot(&snapshot).is_err());
    snapshot.next_pane = 2;
    snapshot.next_stack = usize::MAX;
    assert!(validate_workspace_snapshot(&snapshot).is_err());
}

#[test]
fn workspace_snapshot_rejects_corrupt_identity_and_geometry() {
    let mut mismatched = sample_snapshot();
    mismatched.panes[0].id = "missing-from-layout".to_string();
    assert!(validate_workspace_snapshot(&mismatched).is_err());

    let mut invalid_size = sample_snapshot();
    invalid_size.panes[0].columns = 0;
    assert!(validate_workspace_snapshot(&invalid_size).is_err());

    let mut invalid_active = sample_snapshot();
    invalid_active.active_stack_id = "missing-stack".to_string();
    assert!(validate_workspace_snapshot(&invalid_active).is_err());
}

#[test]
fn new_workspace_never_overwrites_a_locked_or_unindexed_snapshot() {
    let directory = tempfile::tempdir().expect("fixture");
    let path = directory.path().join("named.json");
    let snapshot = sample_snapshot();
    let lock = acquire_workspace_lock(&path).expect("owner");
    assert!(create_workspace_snapshot(&path, &snapshot).is_err());
    assert!(!path.exists());
    drop(lock);
    let lock = create_workspace_snapshot(&path, &snapshot).expect("create");
    assert!(acquire_workspace_lock(&path).is_err());
    drop(lock);
    fs::write(&path, b"orphaned data").expect("existing snapshot");
    assert!(create_workspace_snapshot(&path, &snapshot).is_err());
    assert_eq!(fs::read(&path).expect("snapshot"), b"orphaned data");
    let other = directory.path().join("other.json");
    fs::write(other.with_extension("json.backup"), b"backup").expect("backup");
    assert!(create_workspace_snapshot(&other, &snapshot).is_err());
    assert!(!other.exists());
}

#[test]
fn workspace_snapshot_atomic_write_and_backup_recovery() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock should be after epoch")
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "guic-terminal-workspace-test-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("temporary directory should be created");
    let path = directory.join("workspace.json");
    let backup = path.with_extension("json.backup");

    let snapshot = sample_snapshot();
    write_workspace_snapshot_to(&path, &snapshot).expect("snapshot should write atomically");
    assert_eq!(
        read_workspace_snapshot_from(&path).expect("snapshot should read"),
        snapshot
    );
    assert!(!path.with_extension("json.tmp").exists());

    let mut updated = snapshot.clone();
    updated.terminal_font_size = 18;
    write_workspace_snapshot_to(&path, &updated).expect("snapshot should replace an existing file");
    assert_eq!(
        read_workspace_snapshot_from(&path).expect("updated snapshot should read"),
        updated
    );
    assert!(!path.with_extension("json.tmp").exists());
    assert!(!backup.exists());

    fs::copy(&path, &backup).expect("backup should be created");
    fs::write(&path, b"not valid JSON").expect("primary should be corrupted for the test");
    assert_eq!(
        read_workspace_snapshot_from(&path).expect("backup should recover"),
        updated
    );

    fs::remove_dir_all(directory).expect("temporary directory should be removed");
}

#[test]
fn workspace_snapshot_full_disk_failure_preserves_the_previous_file() {
    let directory = std::env::temp_dir().join(format!(
        "muxt-workspace-full-disk-test-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("temporary directory should be created");
    let path = directory.join("workspace.json");
    let original = b"previous durable workspace";
    fs::write(&path, original).expect("existing workspace should be written");

    let error = atomic_replace_workspace_file(&path, b"replacement", |file, bytes| {
        file.write_all(&bytes[..4])?;
        Err(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "simulated full disk",
        ))
    })
    .expect_err("a full disk must abort the atomic replacement");
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::StorageFull)
    );
    assert_eq!(
        fs::read(&path).expect("the previous workspace should remain readable"),
        original
    );
    assert!(!path.with_extension("json.tmp").exists());
    assert!(!path.with_extension("json.backup").exists());

    fs::remove_dir_all(directory).expect("temporary directory should be removed");
}

#[test]
fn workspace_snapshot_migrates_version_zero_metadata() {
    let directory = std::env::temp_dir().join(format!(
        "muxt-workspace-migration-test-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("temporary directory should be created");
    let path = directory.join("workspace.json");
    let mut value = serde_json::to_value(sample_snapshot()).expect("snapshot serializes");
    value["version"] = serde_json::Value::from(0);
    let object = value
        .as_object_mut()
        .expect("snapshot should serialize as an object");
    object.remove("window");
    object.remove("navigator_visible");
    object.remove("navigator_width");
    object.remove("pane_zoomed");
    object.remove("terminal_font_size");
    value["panes"][0]
        .as_object_mut()
        .expect("pane should serialize as an object")
        .remove("custom_title");
    fs::write(
        &path,
        serde_json::to_vec_pretty(&value).expect("legacy snapshot serializes"),
    )
    .expect("legacy snapshot is written");

    let migrated = decode_workspace_snapshot(&path).expect("legacy snapshot migrates");
    assert_eq!(migrated.version, WORKSPACE_SNAPSHOT_VERSION);
    assert_eq!(migrated.window, None);
    assert_eq!(migrated.terminal_font_size, 0);
    assert_eq!(migrated.navigator_width, DEFAULT_NAVIGATOR_WIDTH);
    assert!(!migrated.panes[0].custom_title);

    fs::remove_dir_all(directory).expect("temporary directory is removed");
}

#[gpui::test]
fn settings_conflict_does_not_switch_the_workspace_or_lose_its_lock(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let root = tempfile::tempdir().expect("fixture");
    let path = root.path().join("current.json");
    let settings = AppSettings {
        default_profile: "missing-test-shell".into(),
        ..AppSettings::default()
    };
    let (workspace, cx) =
        cx.add_window_view(|_, cx| TerminalWorkspace::new(settings, None, path.clone(), cx));
    workspace.update(cx, |workspace, _| {
        let label = format!("audit-{}", std::process::id());
        let snapshot = workspace.snapshot();
        workspace
            .settings
            .source_bytes
            .replace(Some(b"stale".to_vec()));
        let (id, orphan) = available_workspace_path(&label, &[]).expect("new path");
        let error = workspace
            .register_workspace(&label, &snapshot)
            .expect_err("conflicting settings");
        assert!(error.to_string().contains("settings changed on disk"));
        assert_eq!(workspace.snapshot_path, path);
        assert!(workspace.settings.named_workspaces.is_empty());
        assert!(acquire_workspace_lock(&path).is_err());
        assert_eq!(
            read_workspace_snapshot_from(&orphan).expect("retained copy"),
            snapshot
        );
        assert_ne!(
            available_workspace_path(&label, &[]).expect("retry path").0,
            id
        );
        fs::remove_file(orphan).expect("clean up test snapshot");
    });
}

#[gpui::test]
fn workspace_restore_does_not_launch_tasks_or_unrecognized_commands(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = tempfile::tempdir().expect("workspace fixture");
    let settings = AppSettings {
        default_profile: "muxt-missing-test-shell".into(),
        task_profiles: vec![TaskProfile {
            id: "test".into(),
            label: "Task requiring confirmation".into(),
            executable: "muxt-missing-test-task".into(),
            arguments: Vec::new(),
            working_directory: None,
            environment: Default::default(),
            confirm_before_run: true,
        }],
        ..AppSettings::default()
    };
    let (workspace, cx) = cx.add_window_view(|_, cx| {
        TerminalWorkspace::new(settings, None, directory.path().join("workspace.json"), cx)
    });
    for shell in [
        "task:test",
        "muxt-untrusted-snapshot-command",
        "ssh:missing",
        "tmux:missing",
    ] {
        workspace.update(cx, |workspace, cx| {
            let mut snapshot = workspace.snapshot();
            snapshot.panes[0].dirty = true;
            snapshot.panes[0].busy = true;
            snapshot.panes[0].shell = shell.into();
            workspace
                .restore_snapshot(snapshot, cx)
                .expect("restore metadata");
            let pane = &workspace.panes[0];
            assert!(pane.session.is_none());
            assert!(matches!(pane.lifecycle, PaneLifecycle::Disconnected));
            assert_eq!(pane.shell.as_ref(), shell);
            assert!(!pane.status.busy && !pane.status.dirty);
            let output = accessible_terminal_text(&pane.model.borrow());
            assert!(output.contains("Restart Terminal"));
            assert!(!output.contains("workspace metadata"));
            assert!(command_is_available(
                WorkspaceCommand::RestartTerminal,
                workspace.command_availability()
            ));
            assert!(workspace.confirm_pane_launch(shell));
            for command in [
                WorkspaceCommand::SplitRight,
                WorkspaceCommand::DuplicateTab,
                WorkspaceCommand::RestartTerminal,
            ] {
                assert_eq!(
                    workspace.launch_target(command),
                    Some(("terminal-1", shell))
                );
            }
            workspace.closed_tabs.push_front(pane_snapshot(pane));
            assert_eq!(
                workspace.launch_target(WorkspaceCommand::ReopenClosedTab),
                Some(("terminal-1", shell))
            );
        });
    }
}

#[test]
fn legacy_nested_splits_restore_unique_resize_targets() {
    fn remove_split_ids(node: &mut serde_json::Value) {
        if let Some(split) = node.get_mut("Split") {
            split
                .as_object_mut()
                .expect("split is an object")
                .remove("id");
            remove_split_ids(&mut split["first"]);
            remove_split_ids(&mut split["second"]);
        }
    }

    let mut snapshot = sample_snapshot();
    for number in 2..=3 {
        let mut pane = snapshot.panes[0].clone();
        pane.id = format!("terminal-{number}");
        pane.title = format!("Terminal {number}");
        snapshot.panes.push(pane);
    }
    let tabs = |stack, pane| {
        DockNode::Tabs(DockTabs::new(
            stack,
            vec![DockTab::new(pane, pane, "default")],
        ))
    };
    snapshot.layout = DockLayout::new(DockNode::horizontal(
        tabs("main", "terminal-1"),
        DockNode::horizontal(
            tabs("middle", "terminal-2"),
            tabs("right", "terminal-3"),
            600,
        ),
        400,
    ));
    assert!(snapshot.layout.select_tab("right", "terminal-3"));
    snapshot.active_stack_id = "right".into();
    snapshot.active_pane_id = "terminal-3".into();
    snapshot.next_pane = 4;
    let mut value = serde_json::to_value(&snapshot).expect("snapshot serializes");
    remove_split_ids(&mut value["layout"]["root"]);
    value["layout"]
        .as_object_mut()
        .expect("layout is an object")
        .remove("next_split_id");
    let directory =
        std::env::temp_dir().join(format!("muxt-legacy-split-test-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("temporary directory exists");
    let path = directory.join("workspace.json");
    fs::write(
        &path,
        serde_json::to_vec(&value).expect("legacy snapshot serializes"),
    )
    .expect("legacy snapshot is written");
    let restored = decode_workspace_snapshot(&path).expect("legacy snapshot decodes");
    let mut layout = normalize_legacy_split_ratios(restored.layout);
    let DockNode::Split {
        id: outer_id,
        second,
        ..
    } = layout.root()
    else {
        panic!("outer split is preserved");
    };
    let DockNode::Split { id: inner_id, .. } = second.as_ref() else {
        panic!("inner split is preserved");
    };
    assert!(!outer_id.is_empty());
    assert!(!inner_id.is_empty());
    assert_ne!(outer_id, inner_id);
    let outer_id = outer_id.clone();
    let inner_id = inner_id.clone();
    assert!(layout.apply(&DockCommand::ResizeSplit(
        DockSplitResize::new("middle", DockAxis::Horizontal, 20).split_id(outer_id.clone())
    )));
    let DockNode::Split {
        id, ratio, second, ..
    } = layout.root()
    else {
        panic!("resizing preserves the outer split");
    };
    assert_eq!(id, &outer_id);
    assert_eq!(*ratio, 20);
    assert!(matches!(second.as_ref(), DockNode::Split { id, ratio: 600, .. } if id == &inner_id));
    assert_eq!(layout.focused_stack_id().map(AsRef::as_ref), Some("right"));
    assert_eq!(layout.tab_count(), 3);
    let roundtrip = DockLayout::from_json(&layout.to_json().expect("layout serializes"))
        .expect("layout restores");
    assert_eq!(roundtrip, layout);
    fs::remove_dir_all(directory).expect("temporary directory is removed");
}

#[test]
fn snapshot_pruning_preserves_active_ownership() {
    let directory = tempfile::tempdir().expect("fixture");
    let path = directory.path().join("workspace-active.json");
    fs::write(&path, b"{}").expect("snapshot");
    let owner = acquire_workspace_lock(&path).expect("owner lock");
    prune_independent_window_snapshots(directory.path(), 0);
    assert!(path.exists(), "an active workspace must not be pruned");
    assert!(
        acquire_workspace_lock(&path).is_err(),
        "ownership must remain exclusive"
    );
    drop(owner);
    prune_independent_window_snapshots(directory.path(), 0);
    assert!(!path.exists(), "closed workspace can be pruned");
}

#[test]
fn independent_window_snapshot_pruning_is_bounded() {
    let directory =
        std::env::temp_dir().join(format!("muxt-window-prune-test-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("temporary directory is created");
    for index in 0..5 {
        fs::write(directory.join(format!("workspace-{index}.json")), b"{}")
            .expect("snapshot is written");
    }
    fs::write(directory.join("unrelated.json"), b"{}").expect("unrelated file is written");

    prune_independent_window_snapshots(&directory, 2);

    let retained = fs::read_dir(&directory)
        .expect("directory is readable")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("workspace-") && name.ends_with(".json"))
        .count();
    assert_eq!(retained, 2);
    assert!(directory.join("unrelated.json").exists());
    fs::remove_dir_all(directory).expect("temporary directory is removed");
}

#[test]
fn project_directory_resolution_is_canonical_and_rejects_files() {
    let directory = std::env::temp_dir().join(format!(
        "muxt-project-directory-test-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("temporary directory is created");
    let file = directory.join("file.txt");
    fs::write(&file, b"test").expect("test file is written");

    assert_eq!(
        resolve_project_directory(directory.to_string_lossy().as_ref())
            .expect("directory should resolve"),
        directory
            .canonicalize()
            .expect("directory should canonicalize")
    );
    assert!(resolve_project_directory(file.to_string_lossy().as_ref()).is_err());
    assert!(resolve_project_directory("").is_err());

    fs::remove_dir_all(directory).expect("temporary directory is removed");
}

#[test]
fn named_workspace_ids_are_stable_safe_and_unique() {
    let existing = vec![NamedWorkspace {
        id: "project-alpha".into(),
        label: "Project Alpha".into(),
        last_opened_ms: 0,
    }];
    assert_eq!(
        unique_workspace_id("Project Alpha", &existing),
        "project-alpha-2"
    );
    assert_eq!(unique_workspace_id("日本語", &[]), "workspace");
    assert_eq!(unique_workspace_id("CON", &[]), "con-2");
    assert_eq!(unique_workspace_id("NUL", &[]), "nul-2");
    #[cfg(windows)]
    assert!(named_workspace_snapshot_path("AUX").is_err());
    assert!(named_workspace_snapshot_path("../escape").is_err());
}

#[gpui::test]
fn workspace_surfaces_corrupted_snapshot_and_unwritable_storage(cx: &mut TestAppContext) {
    cx.update(guic::init);
    let directory = std::env::temp_dir().join(format!(
        "muxt-workspace-failure-test-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("temporary directory should be created");
    let corrupt_path = directory.join("corrupt.json");
    fs::write(&corrupt_path, b"not valid JSON").expect("corrupt snapshot should be written");
    let blocked_parent = directory.join("not-a-directory");
    fs::write(&blocked_parent, b"occupied").expect("blocking file should be written");
    let unwritable_path = blocked_parent.join("workspace.json");
    let settings = AppSettings {
        default_profile: format!("muxt-missing-shell-{}", std::process::id()),
        ..AppSettings::default()
    };

    let corrupt_window = cx.add_window({
        let settings = settings.clone();
        move |_, cx| TerminalWorkspace::new(settings, None, corrupt_path, cx)
    });
    let unwritable_window =
        cx.add_window(move |_, cx| TerminalWorkspace::new(settings, None, unwritable_path, cx));
    let corrupt = corrupt_window
        .root(cx)
        .expect("corrupt workspace should still create a window");
    let unwritable = unwritable_window
        .root(cx)
        .expect("unwritable workspace should still create a window");

    corrupt.read_with(cx, |workspace, _| {
        assert!(workspace.status.contains("restore failed"));
        assert!(
            workspace.workspace_lock.is_none(),
            "failed restore must not overwrite its source"
        );
        assert_eq!(workspace.panes.len(), 1);
    });
    unwritable.read_with(cx, |workspace, _| {
        assert!(workspace.status.contains("read-only"));
        assert!(workspace.workspace_lock.is_none());
    });

    fs::remove_dir_all(directory).expect("temporary directory should be removed");
}
