//! Application windows, saved bounds, and platform lifecycle hooks.
use super::bindings::{application_menus, apply_workspace_key_bindings};
use super::preferences::{configure_crash_reports, configured_theme};
use super::workspace_storage::{
    independent_window_snapshot_path, read_workspace_snapshot_from, settings_path,
};
use super::*;
use gpui::WindowOptions;
use guic::prelude::Root;

impl TerminalWorkspace {
    pub(super) fn open_new_window(&mut self, cx: &mut Context<Self>) {
        if cx
            .default_global::<WorkspaceRegistry>()
            .0
            .iter()
            .filter(|entry| entry.upgrade().is_some())
            .count()
            >= 4
        {
            self.status = "Window limit: close a window before opening another (4 maximum)".into();
            cx.notify();
            return;
        }

        let settings = self.settings.clone();
        let snapshot_path = match independent_window_snapshot_path() {
            Ok(path) => path,
            Err(error) => {
                self.status = SharedString::from(format!(
                    "Could not allocate independent window storage: {error}"
                ));
                cx.notify();
                return;
            }
        };
        let options = WindowOptions {
            window_min_size: Some(size(px(320.), px(240.))),
            window_bounds: Some(initial_window_bounds(1120., 720., cx)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Muxt".into()),
                appears_transparent: cfg!(target_os = "windows"),
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, move |window, cx| {
            let app = cx.new(|cx| TerminalWorkspace::new(settings, None, snapshot_path, cx));
            if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
                window.on_next_frame(move |window, cx| window.focus(&focus, cx));
            }
            install_window_close_handler(&app, window, cx);
            cx.new(|cx| Root::new(app, window, cx))
        }) {
            Ok(_) => self.status = SharedString::from("Opened a new window"),
            Err(error) => {
                self.status = SharedString::from(format!("Could not open a new window: {error}"));
            }
        }
        cx.notify();
    }
}

pub(super) fn install_window_close_handler(
    app: &Entity<TerminalWorkspace>,
    window: &mut Window,
    cx: &mut App,
) {
    app.update(cx, |this, cx| {
        this.window_snapshot = Some(window_snapshot(window));
        cx.observe_window_bounds(window, |this, window, _| {
            this.window_snapshot = Some(window_snapshot(window));
            this.mark_structure_changed();
        })
        .detach();
    });
    cx.default_global::<WorkspaceRegistry>()
        .0
        .retain(|entry| entry.upgrade().is_some());
    cx.default_global::<WorkspaceRegistry>()
        .0
        .push(app.downgrade());
    let app = app.downgrade();
    window.on_window_should_close(cx, move |_, cx| {
        app.update(cx, |this, cx| {
            this.pending_confirmation =
                Some(PendingConfirmation::Command(WorkspaceCommand::CloseWindow));
            cx.notify();
        })
        .is_err()
    });
}

fn window_snapshot(window: &Window) -> WindowSnapshot {
    let bounds = window.window_bounds();
    // AppKit opens a content rect but reports a frame including the title bar.
    // Saving the frame height would add another title bar on every restore.
    #[cfg(target_os = "macos")]
    let bounds = match bounds {
        WindowBounds::Windowed(frame) => {
            WindowBounds::Windowed(Bounds::new(frame.origin, window.viewport_size()))
        }
        other => other,
    };
    let state = match bounds {
        WindowBounds::Windowed(_) => WindowSnapshotState::Windowed,
        WindowBounds::Maximized(_) => WindowSnapshotState::Maximized,
        WindowBounds::Fullscreen(_) => WindowSnapshotState::Fullscreen,
    };
    let bounds = bounds.get_bounds();
    WindowSnapshot {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round().max(1.0) as u32,
        height: f32::from(bounds.size.height).round().max(1.0) as u32,
        state,
    }
}

pub(super) fn initial_window_bounds(width: f32, height: f32, cx: &App) -> WindowBounds {
    let mut frame = Bounds::centered(None, size(px(width), px(height)), cx);
    if let Some(display) = cx.primary_display() {
        let visible = display.visible_bounds();
        let margin = px(64.);
        frame.size.width = frame
            .size
            .width
            .min((visible.size.width - margin).max(px(320.)));
        frame.size.height = frame
            .size
            .height
            .min((visible.size.height - margin).max(px(240.)));
        frame.origin = visible.center() - gpui::point(frame.size.width, frame.size.height) * 0.5;
    }
    WindowBounds::Windowed(frame)
}

fn window_bounds_from_snapshot(snapshot: WindowSnapshot, cx: &App) -> Option<WindowBounds> {
    window_bounds_in_visible_area(snapshot, cx.primary_display()?.visible_bounds())
}

pub(super) fn window_bounds_in_visible_area(
    snapshot: WindowSnapshot,
    mut visible: Bounds<gpui::Pixels>,
) -> Option<WindowBounds> {
    if snapshot.width < 320 || snapshot.height < 240 {
        return None;
    }
    if cfg!(windows) {
        // GPUI restores client bounds; Windows expands them for the native frame.
        // Leave logical-pixel clearance so the title bar remains reachable.
        let inset_x = px(32.0_f32.min(f32::from(visible.size.width) / 4.0));
        let inset_y = px(32.0_f32.min(f32::from(visible.size.height) / 4.0));
        visible.origin.x += inset_x;
        visible.origin.y += inset_y;
        visible.size.width -= inset_x * 2.0;
        visible.size.height -= inset_y * 2.0;
    }
    let visible_width = f32::from(visible.size.width).max(1.0);
    let visible_height = f32::from(visible.size.height).max(1.0);
    let width = (snapshot.width as f32).clamp(320.0_f32.min(visible_width), visible_width);
    let height = (snapshot.height as f32).clamp(240.0_f32.min(visible_height), visible_height);
    let minimum_x = f32::from(visible.origin.x);
    let minimum_y = f32::from(visible.origin.y);
    let maximum_x = minimum_x + visible_width - width;
    let maximum_y = minimum_y + visible_height - height;
    let bounds = Bounds::new(
        gpui::point(
            px((snapshot.x as f32).clamp(minimum_x, maximum_x)),
            px((snapshot.y as f32).clamp(minimum_y, maximum_y)),
        ),
        size(px(width), px(height)),
    );
    Some(match snapshot.state {
        WindowSnapshotState::Windowed => WindowBounds::Windowed(bounds),
        WindowSnapshotState::Maximized => WindowBounds::Maximized(bounds),
        WindowSnapshotState::Fullscreen => WindowBounds::Fullscreen(bounds),
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn reopen_application(cx: &mut App) {
    let result = if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied())
    {
        window.update(cx, |_, window, _| window.activate_window())
    } else {
        workspace_snapshot_path()
            .and_then(|path| open_application_window(path, cx))
            .map(|_| ())
    };
    if let Err(error) = result {
        eprintln!("Muxt could not reopen its terminal workspace window: {error:#}");
    } else {
        cx.activate(true);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn handle_windowless_command(action: &InvokeCommand, cx: &mut App) {
    if !cx.windows().is_empty() {
        return;
    }
    // Window actions handle confirmation and persistence while a workspace is open.
    if action.command == WorkspaceCommand::Quit.id() {
        cx.quit();
    } else if action.command == WorkspaceCommand::NewWindow.id() {
        reopen_application(cx);
    }
}

pub(crate) fn open_application_window(
    snapshot_path: PathBuf,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<Root>> {
    let (settings, mut settings_warning) =
        match settings_path().and_then(|path| AppSettings::load_or_create(&path)) {
            Ok(settings) => (settings, None),
            Err(error) => (
                AppSettings::default(),
                Some(format!(
                    "Settings could not be loaded; using defaults: {error}"
                )),
            ),
        };
    cx.set_theme(configured_theme(settings.theme));
    if settings.crash_reports_enabled {
        let crash_reporter = configure_crash_reports(true);
        if let Err(error) = crash_reporter {
            let warning = format!("Crash reporting is unavailable: {error}");
            settings_warning = Some(
                settings_warning
                    .map_or(warning.clone(), |existing| format!("{existing}; {warning}")),
            );
        }
    }
    apply_workspace_key_bindings(&settings, cx);
    let initial_shell_profiles = discover_shell_profiles();
    let initial_ssh_profiles = settings.merged_ssh_profiles();
    cx.set_menus(application_menus(
        CommandAvailability {
            has_pane: true,
            has_session: true,
            tab_count: 1,
            can_persist: true,
            ..CommandAvailability::default()
        },
        &settings,
        &initial_shell_profiles,
        &initial_ssh_profiles,
    ));

    #[cfg(target_os = "macos")]
    let snapshot_path = cx
        .try_global::<LastClosedWorkspace>()
        .map_or(snapshot_path, |workspace| workspace.0.clone());
    open_workspace_window(settings, settings_warning, snapshot_path, cx)
}

pub(super) fn open_workspace_window(
    settings: AppSettings,
    settings_warning: Option<String>,
    snapshot_path: PathBuf,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<Root>> {
    let restored_window = read_workspace_snapshot_from(&snapshot_path)
        .ok()
        .and_then(|snapshot| snapshot.window)
        .and_then(|snapshot| window_bounds_from_snapshot(snapshot, cx));
    let options = WindowOptions {
        window_min_size: Some(size(px(320.), px(240.))),
        window_bounds: Some(
            restored_window.unwrap_or_else(|| initial_window_bounds(1280., 760., cx)),
        ),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Muxt".into()),
            appears_transparent: cfg!(target_os = "windows"),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        let app =
            cx.new(|cx| TerminalWorkspace::new(settings, settings_warning, snapshot_path, cx));
        if let Some(focus) = app.read(cx).active_pane().map(|pane| pane.focus.clone()) {
            window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        }
        install_window_close_handler(&app, window, cx);
        cx.new(|cx| Root::new(app, window, cx))
    })
}
