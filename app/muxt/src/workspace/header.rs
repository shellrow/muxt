//! Window header, toolbar menus, and platform-specific title bars.
#[cfg(windows)]
use super::bindings::{application_menus, in_window_menu_items};
use super::dispatch::command_is_available;
use super::menus::ScrollableMenu;
use super::render::needs_client_titlebar;
use super::toolbar::Tool;
use super::*;
#[cfg(windows)]
use gpui::MenuItem as AppMenuItem;

impl TerminalWorkspace {
    pub(super) fn render_toolbar_menu(
        &self,
        compact_menubar: bool,
        trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(menu_kind) = self.toolbar_menu else {
            return div().into_any_element();
        };
        #[cfg(not(windows))]
        let _ = compact_menubar;
        let items = match menu_kind {
            #[cfg(windows)]
            ToolbarMenuKind::ApplicationList => application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .into_iter()
            .enumerate()
            .map(|(index, menu)| {
                GuicMenuItem::new(format!("bar:{index}"), format!("{} ›", menu.name))
            })
            .collect(),
            #[cfg(target_os = "windows")]
            ToolbarMenuKind::Application(index) => application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .get(index)
            .map(|menu| {
                if let Some(AppMenuItem::Submenu(submenu)) = self
                    .application_submenu
                    .and_then(|index| menu.items.get(index))
                {
                    let mut items = vec![GuicMenuItem::new("menu:back", "‹ Back")];
                    items.extend(in_window_menu_items(&submenu.items));
                    items
                } else {
                    let mut items = in_window_menu_items(&menu.items);
                    if compact_menubar {
                        items.insert(0, GuicMenuItem::new("bar:back", "‹ All Menus"));
                    }
                    items
                }
            })
            .unwrap_or_default(),
            ToolbarMenuKind::NewTerminal => {
                let mut items = vec![GuicMenuItem::new(
                    WorkspaceCommand::NewTerminal.id(),
                    "Default Profile",
                )];
                for profile in &self.shell_profiles {
                    if !profile.is_default() {
                        items.push(
                            GuicMenuItem::new(
                                format!("shell:{}", profile.id()),
                                profile.label().clone(),
                            )
                            .disabled(!profile.is_available()),
                        );
                    }
                }
                items
            }
            ToolbarMenuKind::Split => vec![
                GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
                GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::BalancePanes.id(), "Balance Panes"),
            ],
            ToolbarMenuKind::More => vec![
                GuicMenuItem::new(WorkspaceCommand::ShowPalette.id(), "Command Palette…"),
                GuicMenuItem::new(
                    WorkspaceCommand::ToggleNavigator.id(),
                    if self.navigator_visible {
                        "Hide Navigator"
                    } else {
                        "Show Navigator"
                    },
                ),
                GuicMenuItem::new(WorkspaceCommand::OpenLocalFiles.id(), "File Explorer…"),
                GuicMenuItem::new(WorkspaceCommand::QuickConnectSsh.id(), "Quick Connect SSH…"),
                GuicMenuItem::new(
                    WorkspaceCommand::QuickConnectSftp.id(),
                    "Quick Connect SFTP…",
                ),
                GuicMenuItem::new(WorkspaceCommand::ShowSettings.id(), "Settings…"),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
                GuicMenuItem::new(WorkspaceCommand::RenameTab.id(), "Rename Tab…"),
                GuicMenuItem::new(WorkspaceCommand::TogglePinTab.id(), "Pin or Unpin Tab"),
                GuicMenuItem::new(
                    WorkspaceCommand::TogglePaneZoom.id(),
                    if self.pane_zoomed {
                        "Restore Pane Layout"
                    } else {
                        "Zoom Active Pane"
                    },
                ),
                GuicMenuItem::separator(),
                GuicMenuItem::new(WorkspaceCommand::RestartTerminal.id(), "Restart Terminal"),
                GuicMenuItem::new(
                    WorkspaceCommand::TerminateTerminal.id(),
                    "Terminate Process",
                )
                .danger(true),
                GuicMenuItem::new(
                    WorkspaceCommand::ForceCloseTerminal.id(),
                    "Force Close Process",
                )
                .danger(true),
            ],
        };
        let workspace = cx.entity();
        let close_workspace = workspace.clone();
        let availability = self.command_availability();
        let items = items
            .into_iter()
            .map(|item| {
                let Some(command) = WorkspaceCommand::from_id(item.id()) else {
                    return item;
                };
                let disabled =
                    !item.is_activatable() || !command_is_available(command, availability);
                let mut item = item.disabled(disabled);
                if let Some(keys) = self.settings.display_binding_for(command) {
                    item = item.shortcut(keys);
                }
                item
            })
            .collect();
        let menu = GuicMenu::new(format!("toolbar-{menu_kind:?}-menu"))
            .items(items)
            .min_width(190.0)
            .focusable(self.toolbar_menu_focus.clone())
            .active_index(self.toolbar_menu_active)
            .on_highlight(cx.listener(|this, index: &usize, _, cx| {
                this.toolbar_menu_active = Some(*index);
                cx.notify();
            }))
            .on_activate(cx.listener(|this, command_id: &SharedString, window, cx| {
                #[cfg(target_os = "windows")]
                if let Some(index) = command_id.strip_prefix("bar:") {
                    this.toolbar_menu = Some(index.parse().map_or(
                        ToolbarMenuKind::ApplicationList,
                        ToolbarMenuKind::Application,
                    ));
                    this.application_submenu = None;
                    this.toolbar_menu_active = None;
                    cx.notify();
                    return;
                }
                #[cfg(windows)]
                if let Some(index) = command_id.strip_prefix("menu:") {
                    this.application_submenu = index.parse().ok();
                    this.toolbar_menu_active = None;
                    cx.notify();
                    return;
                }
                let _ = this;
                window.dispatch_action(
                    Box::new(InvokeCommand {
                        command: command_id.to_string(),
                    }),
                    cx,
                );
            }))
            .on_close(move |window, cx| {
                close_workspace.update(cx, |this, cx| {
                    this.close_toolbar_menu(window, cx);
                });
            });
        div()
            .id("toolbar-menu-surface")
            .debug_selector(|| "toolbar-menu-surface".into())
            .occlude()
            .on_mouse_down_out(move |event, window, cx| {
                if trigger_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                workspace.update(cx, |this, cx| this.close_toolbar_menu(window, cx));
            })
            .child(ScrollableMenu(menu))
            .into_any_element()
    }

    pub(super) fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.render_header_with_chrome(
            needs_client_titlebar(window.window_decorations(), window.is_fullscreen()),
            window,
            cx,
        )
    }

    #[cfg(target_os = "windows")]
    pub(super) fn render_application_menubar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx).clone();
        let mut bar = div()
            .id("application-menubar")
            .debug_selector(|| "application-menubar".into())
            .flex()
            .flex_shrink_0()
            .h(px(32.0))
            .w_full()
            .items_center()
            .bg(theme.background())
            .text_color(theme.foreground())
            .border_b_1()
            .border_color(theme.border());
        // Keep the native caption controls and a drag region reachable on narrow screens.
        let compact = window.viewport_size().width < px(680.)
            || self.toolbar_menu == Some(ToolbarMenuKind::ApplicationList);
        let menus = if compact {
            let kind = match self.toolbar_menu {
                Some(kind @ ToolbarMenuKind::Application(_)) => kind,
                _ => ToolbarMenuKind::ApplicationList,
            };
            vec![(kind, SharedString::from("Menu"))]
        } else {
            application_menus(
                self.command_availability(),
                &self.settings,
                &self.shell_profiles,
                &self.ssh_profiles,
            )
            .into_iter()
            .enumerate()
            .map(|(index, menu)| (ToolbarMenuKind::Application(index), menu.name))
            .collect()
        };
        for (index, (kind, name)) in menus.into_iter().enumerate() {
            let open = self.toolbar_menu == Some(kind);
            let hover = theme.secondary();
            let label = div()
                .id(SharedString::from(format!("application-menu-{index}")))
                .debug_selector(move || format!("guic-button-application-menu-{index}"))
                .accessibility(
                    AccessibilityProps::new(Role::Button)
                        .label(name.clone())
                        .expanded(open),
                )
                .h(px(31.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .bg(if open { hover } else { theme.background() })
                .hover(move |style| style.bg(hover))
                .tab_index(0)
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_toolbar_menu(kind, window, cx);
                }));
            let bounds = Rc::new(Cell::new(None));
            let content = open.then(|| self.render_toolbar_menu(compact, bounds.clone(), cx));
            bar = bar.child(toolbar_popover(label, content, bounds, false));
        }
        bar = bar.child(windows_caption_drag(
            self.active_named_workspace()
                .map(|workspace| workspace.label.clone()),
        ));
        if !window.is_fullscreen() {
            for (id, label, glyph, area) in [
                (
                    "windows-caption-minimize",
                    "Minimize window",
                    "\u{e921}",
                    gpui::WindowControlArea::Min,
                ),
                (
                    "windows-caption-maximize",
                    if window.is_maximized() {
                        "Restore window"
                    } else {
                        "Maximize window"
                    },
                    if window.is_maximized() {
                        "\u{e923}"
                    } else {
                        "\u{e922}"
                    },
                    gpui::WindowControlArea::Max,
                ),
                (
                    "windows-caption-close",
                    "Close window",
                    "\u{e8bb}",
                    gpui::WindowControlArea::Close,
                ),
            ] {
                let close = id == "windows-caption-close";
                let hover = if close {
                    gpui::rgb(0xc42b1c).into()
                } else {
                    theme.secondary()
                };
                bar = bar.child(
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .accessibility(AccessibilityProps::new(Role::Button).label(label))
                        .window_control_area(area)
                        .w(px(46.0))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family("Segoe MDL2 Assets")
                        .text_size(px(10.0))
                        .hover(move |style| style.bg(hover))
                        .child(glyph)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            match area {
                                gpui::WindowControlArea::Min => window.minimize_window(),
                                gpui::WindowControlArea::Max => {
                                    window.zoom_window();
                                    window.refresh();
                                }
                                gpui::WindowControlArea::Close => this.execute_command(
                                    WorkspaceCommand::CloseWindow.id(),
                                    window,
                                    cx,
                                ),
                                _ => {}
                            }
                            cx.stop_propagation();
                        })),
                );
            }
        }
        bar.into_any_element()
    }

    pub(super) fn render_header_with_chrome(
        &self,
        client_titlebar: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let controls = window.window_controls();
        let maximized = window.is_maximized();
        let title = self.active_named_workspace().map_or_else(
            || "Muxt".to_string(),
            |workspace| format!("{} — Muxt", workspace.label),
        );
        let title_region = if client_titlebar {
            div()
                .id("window-titlebar-drag")
                .debug_selector(|| "window-titlebar-drag".into())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .text_color(theme.foreground())
                .text_size(px(13.0))
                .child(div().truncate().child(title))
                // Only this region starts a compositor move. Controls are siblings,
                // so pressing a button never starts a move or toggles maximization.
                .on_mouse_down(MouseButton::Left, move |event, window, _| {
                    if event.click_count == 2 {
                        if controls.maximize && window.is_resizable() {
                            window.zoom_window();
                        }
                    } else {
                        window.start_window_move();
                    }
                })
                .on_mouse_down(MouseButton::Right, move |event, window, _| {
                    if controls.window_menu {
                        window.show_window_menu(event.position);
                    }
                })
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        };
        let mut header = div()
            .debug_selector(|| "workspace-header".to_string())
            .bg(theme.muted())
            .w_full()
            .h(px(32.0))
            .min_w_0()
            .px_2()
            .border_b_1()
            .border_color(theme.border())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.0));
        let available =
            window.viewport_size().width - if client_titlebar { px(144.) } else { px(0.) };
        let compact = available < px(if self.pane_zoomed { 520. } else { 420. });
        let divider = theme.border();
        if available >= px(600.) {
            header = header
                .child(self.toolbar_control(Tool::Navigator, true, window, cx))
                .child(self.toolbar_control(Tool::Files, true, window, cx))
                .child(div().mx_1().w(px(1.)).h(px(16.)).bg(divider))
                .child(self.toolbar_control(Tool::Commands, available < px(800.), window, cx));
        }
        header = header.child(title_region);
        if self.pane_zoomed {
            header = header.child(self.toolbar_control(Tool::Restore, compact, window, cx));
        }
        for tool in [Tool::New, Tool::Split, Tool::Find, Tool::More] {
            header = header.child(self.toolbar_control(tool, compact, window, cx));
        }
        if client_titlebar {
            if controls.minimize && window.is_minimizable() {
                header = header.child(
                    Button::new("−")
                        .id("window-minimize")
                        .accessible_label("Minimize window")
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(|_, window, _| window.minimize_window())
                        .tooltip("Minimize window"),
                );
            }
            if controls.maximize && window.is_resizable() {
                let label = if maximized {
                    "Restore window"
                } else {
                    "Maximize window"
                };
                header = header.child(
                    Button::new(if maximized { "❐" } else { "□" })
                        .id("window-maximize")
                        .accessible_label(label)
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(|_, window, _| {
                            window.zoom_window();
                            window.refresh();
                        })
                        .tooltip(label),
                );
            }
            header = header.child(
                Button::new("×")
                    .id("window-close")
                    .accessible_label("Close window")
                    .secondary()
                    .size(ComponentSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(WorkspaceCommand::CloseWindow.id(), window, cx);
                    }))
                    .tooltip("Close window"),
            );
        }
        header.into_any_element()
    }
}

pub(super) fn toolbar_popover(
    trigger: impl IntoElement,
    content: Option<AnyElement>,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    align_right: bool,
) -> impl IntoElement {
    let mut container = div().relative().flex_shrink_0().child(trigger).child(
        canvas(
            move |bounds, _, _| trigger_bounds.set(Some(bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    if let Some(content) = content {
        let position = div().absolute().top(relative(1.0));
        let (position, anchor) = if align_right {
            (position.right_0(), gpui::Anchor::TopRight)
        } else {
            (position.left_0(), gpui::Anchor::TopLeft)
        };
        container = container.child(
            position.child(guic::core::overlay_portal(
                gpui::anchored()
                    .anchor(anchor)
                    .offset(gpui::point(px(0.0), px(4.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(content),
                guic::core::OverlayPriority::FLOATING,
            )),
        );
    }
    container
}

#[cfg(windows)]
pub(super) fn windows_caption_drag(title: Option<String>) -> impl IntoElement {
    div()
        .id("windows-caption-drag")
        .debug_selector(|| "windows-caption-drag".into())
        .flex_1()
        .min_w_0()
        .h_full()
        .window_control_area(gpui::WindowControlArea::Drag)
        .when_some(title, |drag, title| {
            drag.child(
                canvas(
                    move |bounds, window, cx| {
                        // Keep equal space on both sides of the window center, even
                        // when the menus are wider than the caption buttons.
                        let center = window.viewport_size().width / 2.0;
                        let half = (center - bounds.left()).min(bounds.right() - center) - px(8.0);
                        if half < px(24.0) {
                            return None;
                        }
                        let mut label = div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .child(
                                div()
                                    .debug_selector(|| "windows-caption-title".into())
                                    .truncate()
                                    .child(title),
                            )
                            .into_any_element();
                        label.prepaint_as_root(
                            gpui::point(center - half, bounds.top()),
                            size(half * 2.0, bounds.size.height).into(),
                            window,
                            cx,
                        );
                        Some(label)
                    },
                    |_, label, window, cx| {
                        if let Some(mut label) = label {
                            label.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
        })
}
