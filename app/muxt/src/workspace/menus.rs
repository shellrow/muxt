//! Context menus, toolbar actions, and transient UI dismissal.
use super::clipboard::validated_http_url;
use super::layout::find_tab_stack;
use super::*;

impl TerminalWorkspace {
    pub(super) fn handle_context_menu_event(
        &mut self,
        event: &WorkspaceContextMenuEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkspaceContextMenuEvent::Open { target, anchor } => {
                let selection = match target {
                    WorkspaceContextTarget::Terminal(pane_id) => {
                        find_tab_stack(self.layout.root(), pane_id)
                            .map(|stack_id| DockTabSelection::new(stack_id, pane_id.clone()))
                    }
                    WorkspaceContextTarget::Tab(selection) => Some(selection.clone()),
                };
                if let Some(selection) = selection {
                    let _ = self
                        .layout
                        .select_tab(selection.stack_id(), selection.tab_id());
                    self.active_stack_id = selection.stack_id().clone();
                    self.active_pane_id = selection.tab_id().clone();
                    if let Some(pane) = self
                        .panes
                        .iter_mut()
                        .find(|pane| pane.id == self.active_pane_id)
                    {
                        pane.status.dirty = false;
                    }
                    self.mark_structure_changed();
                }
                self.context_menu = Some(WorkspaceContextMenuState {
                    target: target.clone(),
                    anchor: *anchor,
                });
                let focus = self.context_menu_focus.clone();
                cx.on_next_frame(window, move |this, window, cx| {
                    if this.context_menu.is_some() {
                        window.focus(&focus, cx);
                    }
                });
                cx.notify();
            }
            WorkspaceContextMenuEvent::Close => {
                self.context_menu = None;
                self.focus_active_terminal_next_frame(window, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn toggle_toolbar_menu(
        &mut self,
        menu: ToolbarMenuKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.search_open = false;
        self.toolbar_menu = (self.toolbar_menu != Some(menu)).then_some(menu);
        #[cfg(target_os = "windows")]
        {
            self.application_submenu = None;
        }
        self.toolbar_menu_active = None;
        if self.toolbar_menu.is_some() {
            let focus = self.toolbar_menu_focus.clone();
            cx.on_next_frame(window, move |this, window, cx| {
                if this.toolbar_menu.is_some() {
                    window.focus(&focus, cx);
                }
            });
        } else {
            self.focus_active_terminal_next_frame(window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_toolbar_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_menu = None;
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    pub(super) fn dismiss_topmost_transient(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.toolbar_menu.is_some() {
            self.close_toolbar_menu(window, cx);
        } else if self.context_menu.is_some() {
            self.handle_context_menu_event(&WorkspaceContextMenuEvent::Close, window, cx);
        } else if self.palette_open {
            self.dismiss_palette(window, cx);
        } else if self.search_open {
            self.search_open = false;
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.pending_confirmation.is_some() {
            self.cancel_confirmation(window, cx);
        } else if self.profile_dialog.is_some() {
            self.cancel_profile_dialog(window, cx);
        } else if self.remote_protocol.take().is_some() {
            self.remote_value.clear();
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.workspace_name_prompt.take().is_some() {
            self.workspace_name_value.clear();
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.rename_open {
            self.rename_open = false;
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else if self.take_sftp_prompt(window, cx).is_some() {
            return true;
        } else if self.info_dialog == Some(InfoDialog::LocalFiles) {
            self.dismiss_local_files(window, cx);
        } else if self.info_dialog == Some(InfoDialog::SftpBrowser) {
            self.close_sftp_browser(window, cx);
        } else if self.info_dialog.take().is_some() {
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        } else {
            return false;
        }
        true
    }
}

pub(super) fn tab_context_menu(
    tabs: &DockTabs,
    tab_id: &str,
    pane_count: usize,
) -> Option<GuicMenu> {
    let tab_position = tabs
        .tabs()
        .iter()
        .position(|tab| tab.id().as_ref() == tab_id)?;
    let tab = &tabs.tabs()[tab_position];
    let tab_is_pinned = tab.is_pinned();
    let close_others_disabled = tabs
        .tabs()
        .iter()
        .all(|candidate| candidate.id() == tab.id() || candidate.is_pinned());
    let close_right_disabled = tabs
        .tabs()
        .iter()
        .skip(tab_position + 1)
        .all(DockTab::is_pinned);
    Some(
        GuicMenu::new(format!(
            "terminal-tab-context-{}-{}-menu",
            tabs.id(),
            tab.id()
        ))
        .items(vec![
            GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
            GuicMenuItem::new(WorkspaceCommand::RenameTab.id(), "Rename Tab…"),
            GuicMenuItem::new(
                WorkspaceCommand::TogglePinTab.id(),
                if tab_is_pinned {
                    "Unpin Tab"
                } else {
                    "Pin Tab"
                },
            ),
            GuicMenuItem::separator(),
            GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
            GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
            GuicMenuItem::new(WorkspaceCommand::MoveTabLeft.id(), "Move Left")
                .disabled(tab_position == 0),
            GuicMenuItem::new(WorkspaceCommand::MoveTabRight.id(), "Move Right")
                .disabled(tab_position + 1 >= tabs.tabs().len()),
            GuicMenuItem::new(
                WorkspaceCommand::MoveTabToPreviousPane.id(),
                "Move to Previous Pane",
            ),
            GuicMenuItem::new(
                WorkspaceCommand::MoveTabToNextPane.id(),
                "Move to Next Pane",
            ),
            GuicMenuItem::separator(),
            GuicMenuItem::new(WorkspaceCommand::ClosePane.id(), "Close Tab")
                .disabled(tab_is_pinned || pane_count <= 1)
                .danger(true),
            GuicMenuItem::new(WorkspaceCommand::CloseOtherTabs.id(), "Close Other Tabs")
                .disabled(close_others_disabled),
            GuicMenuItem::new(
                WorkspaceCommand::CloseTabsRight.id(),
                "Close Tabs to the Right",
            )
            .disabled(close_right_disabled),
            GuicMenuItem::new(WorkspaceCommand::ReopenClosedTab.id(), "Reopen Closed Tab"),
        ]),
    )
}

pub(super) fn terminal_context_menu(pane: &PaneRenderState) -> GuicMenu {
    let selected_text = pane.model.borrow().selected_text();
    let has_selection = selected_text.as_ref().is_some_and(|text| !text.is_empty());
    let has_selected_link = pane.hovered_link.is_some()
        || selected_text
            .as_deref()
            .and_then(validated_http_url)
            .is_some();
    let pane_id = &pane.id;
    GuicMenu::new(format!("terminal-context-{pane_id}-menu")).items(vec![
        GuicMenuItem::new(WorkspaceCommand::Copy.id(), "Copy").disabled(!has_selection),
        GuicMenuItem::new(WorkspaceCommand::Paste.id(), "Paste"),
        GuicMenuItem::new(WorkspaceCommand::SelectAll.id(), "Select All"),
        GuicMenuItem::new(WorkspaceCommand::ClearSelection.id(), "Clear Selection"),
        GuicMenuItem::new(WorkspaceCommand::ClearTerminal.id(), "Clear Terminal"),
        GuicMenuItem::new(WorkspaceCommand::SearchSelection.id(), "Find Selection")
            .disabled(!has_selection),
        GuicMenuItem::new(WorkspaceCommand::Search.id(), "Find…"),
        GuicMenuItem::new(
            WorkspaceCommand::ScrollToBottom.id(),
            "Jump to Latest Output",
        ),
        GuicMenuItem::separator(),
        GuicMenuItem::new(
            WorkspaceCommand::OpenSelectedLink.id(),
            "Open Selected Link",
        )
        .disabled(!has_selected_link),
        GuicMenuItem::new(
            WorkspaceCommand::CopySelectedLink.id(),
            "Copy Selected Link",
        )
        .disabled(!has_selected_link),
        GuicMenuItem::separator(),
        GuicMenuItem::new(WorkspaceCommand::SplitRight.id(), "Split Right"),
        GuicMenuItem::new(WorkspaceCommand::SplitDown.id(), "Split Down"),
        GuicMenuItem::new(WorkspaceCommand::DuplicateTab.id(), "Duplicate Tab"),
        GuicMenuItem::new(WorkspaceCommand::ClosePane.id(), "Close Tab").danger(true),
    ])
}

#[derive(gpui::IntoElement)]
pub(super) struct ScrollableMenu(pub(super) GuicMenu);

impl gpui::RenderOnce for ScrollableMenu {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let viewport = window.viewport_size();
        let inset = window.client_inset().unwrap_or_default() * 2.0 + px(16.0);
        div()
            .id("menu-scroll")
            .debug_selector(|| "menu-scroll".into())
            .max_h((viewport.height - inset).max(px(1.0)))
            .max_w((viewport.width - inset).max(px(1.0)))
            .overflow_y_scroll()
            .occlude()
            .child(self.0)
    }
}

pub(super) fn anchored_context_menu(anchor: Point<Pixels>, menu: GuicMenu) -> impl IntoElement {
    gpui::anchored()
        .position(anchor)
        .child(ScrollableMenu(menu))
}

pub(super) fn render_workspace_context_menu(
    anchor: Point<Pixels>,
    menu: GuicMenu,
    router: ContextMenuRouter,
    focus: FocusHandle,
) -> AnyElement {
    let close_router = router.clone();
    let activate_router = router.clone();
    let menu = menu
        .min_width(180.0)
        .focusable(focus)
        .on_activate(move |command_id, window, cx| {
            activate_router(&WorkspaceContextMenuEvent::Close, window, cx);
            window.dispatch_action(
                Box::new(InvokeCommand {
                    command: command_id.to_string(),
                }),
                cx,
            );
        })
        .on_close(move |window, cx| {
            close_router(&WorkspaceContextMenuEvent::Close, window, cx);
        });
    // Keep the menu above every pane and prevent menu clicks from changing
    // the terminal selection before a command (such as Copy) is dispatched.
    guic::core::overlay_portal(
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                move |_, window, cx| {
                    router(&WorkspaceContextMenuEvent::Close, window, cx);
                    cx.stop_propagation();
                },
            ))
            .child(anchored_context_menu(anchor, menu)),
        guic::core::OverlayPriority::MODAL,
    )
}
