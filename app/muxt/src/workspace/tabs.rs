//! Tab selection, bulk actions, and moves within and between windows.
use super::layout::{
    active_tab_id, balance_layout_splits, directional_stack_neighbor, find_stack,
    find_stack_tab_indices, find_tab_stack, nearest_split_for_stack, other_unpinned_tab_selections,
    resize_layout_at_path, stack_contains_tab, unpinned_tab_selections_right,
};
use super::shell::pty_notifier;
use super::*;
use guic::prelude::{DockPlacement, DockStackSelection};

impl TerminalWorkspace {
    pub(super) fn duplicate_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some((title, shell, working_directory)) = self.active_pane().map(|pane| {
            (
                pane.title.clone(),
                pane.shell.clone(),
                pane.working_directory.clone(),
            )
        }) else {
            return;
        };
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let mut pane = Self::create_pane(
            id.clone(),
            format!("{} Copy", title),
            shell.clone(),
            working_directory,
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        pane.custom_title = true;
        self.layout.insert_tab(
            &self.active_stack_id,
            DockTab::new(id.clone(), pane.title.clone(), shell),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.status = SharedString::from("Duplicated terminal tab");
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    fn request_close_panes(
        &mut self,
        selections: Vec<DockTabSelection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selections = selections
            .into_iter()
            .filter(|selection| self.panes.iter().any(|pane| pane.id == *selection.tab_id()))
            .collect::<Vec<_>>();
        if selections.is_empty() {
            self.status = SharedString::from("No tabs available to close");
            cx.notify();
            return;
        }
        let should_confirm = selections.iter().any(|selection| {
            self.panes
                .iter()
                .find(|pane| pane.id == *selection.tab_id())
                .is_some_and(|pane| self.pane_requires_close_confirmation(pane))
        });
        if should_confirm {
            self.pending_confirmation = Some(PendingConfirmation::ClosePanes(selections));
            cx.notify();
        } else {
            self.close_panes_now(&selections, window, cx);
        }
    }

    pub(super) fn close_panes_now(
        &mut self,
        selections: &[DockTabSelection],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut closed = 0;
        for selection in selections {
            if self.panes.len() <= 1 {
                break;
            }
            let before = self.panes.len();
            self.close_pane_now(selection, window, cx);
            closed += usize::from(self.panes.len() < before);
        }
        if closed > 0 {
            self.status = SharedString::from(format!("Closed {closed} terminal tabs"));
            cx.notify();
        }
    }

    pub(super) fn close_other_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selections = find_stack(self.layout.root(), &self.active_stack_id)
            .map(|tabs| other_unpinned_tab_selections(tabs, &self.active_pane_id))
            .unwrap_or_default();
        self.request_close_panes(selections, window, cx);
    }

    pub(super) fn close_tabs_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selections = find_stack(self.layout.root(), &self.active_stack_id)
            .map(|tabs| unpinned_tab_selections_right(tabs, &self.active_pane_id))
            .unwrap_or_default();
        self.request_close_panes(selections, window, cx);
    }

    pub(super) fn toggle_active_tab_pin(&mut self, cx: &mut Context<Self>) {
        let Some(pinned) = find_stack(self.layout.root(), &self.active_stack_id).and_then(|tabs| {
            tabs.tabs()
                .iter()
                .find(|tab| tab.id() == &self.active_pane_id)
                .map(DockTab::is_pinned)
        }) else {
            return;
        };
        if self.layout.apply(&DockCommand::PinTab {
            selection: DockTabSelection::new(
                self.active_stack_id.clone(),
                self.active_pane_id.clone(),
            ),
            pinned: !pinned,
        }) {
            self.status = SharedString::from(if pinned { "Unpinned tab" } else { "Pinned tab" });
            self.mark_structure_changed();
            cx.notify();
        }
    }

    fn close_stack(
        &mut self,
        selection: &DockStackSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stack_id = selection.stack_id().clone();
        let pane_ids = self
            .panes
            .iter()
            .filter(|pane| {
                stack_contains_tab(self.layout.root(), stack_id.as_ref(), pane.id.as_ref())
            })
            .map(|pane| pane.id.clone())
            .collect::<Vec<_>>();
        if !self.layout.close_stack(stack_id.as_ref()) {
            self.status = SharedString::from("Pinned terminal stack cannot be closed");
            cx.notify();
            return;
        }
        for pane_id in pane_ids {
            if let Some(index) = self.panes.iter().position(|pane| pane.id == pane_id) {
                if let Some(session) = &mut self.panes[index].session {
                    let _ = session.terminate();
                }
                self.panes.remove(index);
            }
        }
        self.sync_active_dock_selection();
        self.status = SharedString::from("Closed terminal stack");
        self.mark_structure_changed();
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    pub(super) fn select_tab(
        &mut self,
        selection: &DockTabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.layout
            .select_tab(selection.stack_id().as_ref(), selection.tab_id().as_ref());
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
        self.focus_active_terminal_next_frame(window, cx);
        cx.notify();
    }

    pub(super) fn apply_dock_command(
        &mut self,
        command: &DockCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            DockCommand::SelectTab(selection) => self.select_tab(selection, window, cx),
            DockCommand::CloseTab(selection) => self.close_pane(selection, window, cx),
            DockCommand::CloseStack(selection) => self.close_stack(selection, window, cx),
            _ => {
                let changed = self.layout.apply(command);
                if changed {
                    self.sync_active_dock_selection();
                    self.status = SharedString::from("Updated terminal dock layout");
                    self.mark_structure_changed();
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn accept_cross_window_tab(
        &mut self,
        source_workspace: Option<u64>,
        payload: &DockDragPayload,
        target: &DockDropTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return false;
        }

        let (target_stack_id, target_zone) =
            if find_stack(self.layout.root(), &target.stack_id).is_some() {
                (target.stack_id.clone(), target.zone)
            } else if find_stack(self.layout.root(), &self.active_stack_id).is_some() {
                (self.active_stack_id.clone(), DockDropZone::Center)
            } else {
                return false;
            };
        let current_id = cx.entity().entity_id();
        let workspaces = WORKSPACE_REGISTRY.with(|registry| registry.borrow().clone());
        let mut moved = None;
        for workspace in workspaces {
            let Some(entity) = workspace.upgrade() else {
                continue;
            };
            if entity.entity_id() == current_id {
                continue;
            }
            let source = entity.read(cx);
            let contains_tab = source_workspace.is_none_or(|id| source.workspace_drag_id == id)
                && source.panes.iter().any(|pane| pane.id == payload.tab_id);
            if !contains_tab {
                continue;
            }
            let extracted = entity.update(cx, |source, cx| {
                if source.panes.len() <= 1 {
                    source.status = SharedString::from(
                        "Move another tab first; a window must retain one terminal",
                    );
                    cx.notify();
                    return None;
                }
                let tab = find_stack(source.layout.root(), &payload.stack_id)?
                    .tabs()
                    .iter()
                    .find(|tab| tab.id() == &payload.tab_id)?
                    .clone();
                if !source
                    .layout
                    .apply(&DockCommand::CloseTab(DockTabSelection::new(
                        payload.stack_id.clone(),
                        payload.tab_id.clone(),
                    )))
                {
                    return None;
                }
                let pane_index = source
                    .panes
                    .iter()
                    .position(|pane| pane.id == payload.tab_id)?;
                let pane = source.panes.remove(pane_index);
                source.focus_subscriptions.remove(&payload.tab_id);
                source.sync_active_dock_selection();
                source.status = SharedString::from("Moved terminal to another window");
                source.mark_structure_changed();
                cx.notify();
                Some(CrossWindowTab {
                    pane,
                    pinned: tab.is_pinned(),
                })
            });
            if let Some(tab) = extracted {
                moved = Some((entity, tab));
                break;
            }
        }
        let Some((source_entity, mut moved)) = moved else {
            return false;
        };
        let pane_id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let tab = DockTab::new(
            pane_id.clone(),
            moved.pane.title.clone(),
            moved.pane.shell.clone(),
        )
        .pinned(moved.pinned);
        let fallback_tab = tab.clone();
        let mut inserted = match target_zone {
            DockDropZone::Center => self.layout.insert_tab(&target_stack_id, tab),
            zone => self.layout.split_stack_with_tab(
                &target_stack_id,
                match zone {
                    DockDropZone::Left => DockPlacement::Left,
                    DockDropZone::Right => DockPlacement::Right,
                    DockDropZone::Top => DockPlacement::Top,
                    DockDropZone::Bottom => DockPlacement::Bottom,
                    DockDropZone::Center => return false,
                },
                {
                    let stack_id = SharedString::from(format!("split-{}", self.next_stack));
                    self.next_stack += 1;
                    stack_id
                },
                tab,
            ),
        };
        if !inserted {
            inserted = self.layout.insert_tab(&self.active_stack_id, fallback_tab);
            self.status = SharedString::from(
                "The requested drop zone disappeared; moved terminal to the active pane",
            );
        }
        if !inserted {
            let rollback_tab = DockTab::new(
                moved.pane.id.clone(),
                moved.pane.title.clone(),
                moved.pane.shell.clone(),
            )
            .pinned(moved.pinned);
            source_entity.update(cx, |source, cx| {
                let restored = source
                    .layout
                    .insert_tab(&payload.stack_id, rollback_tab.clone())
                    || source
                        .layout
                        .insert_tab(&source.active_stack_id, rollback_tab);
                if restored {
                    source.panes.push(moved.pane);
                    source.status = SharedString::from(
                        "The destination changed before the drop; kept terminal in this window",
                    );
                    source.sync_active_dock_selection();
                    source.mark_structure_changed();
                    cx.notify();
                }
            });
            self.status = SharedString::from("The destination could not accept the terminal");
            return false;
        }
        moved.pane.id = pane_id.clone();
        moved.pane.focus = cx.focus_handle();
        moved.pane.input_state = cx.new(|_| TerminalInputState::new());
        if let Some(session) = &mut moved.pane.session {
            session.set_output_notifier(pty_notifier(&self.output_events));
        }
        self.panes.push(moved.pane);
        if let Some(stack_id) = find_tab_stack(self.layout.root(), &pane_id) {
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id;
            let _ = self
                .layout
                .select_tab(&self.active_stack_id, &self.active_pane_id);
        }
        true
    }

    pub(super) fn sync_active_dock_selection(&mut self) {
        if let Some(stack_id) = self.layout.focused_stack_id().cloned()
            && let Some(tab_id) = active_tab_id(self.layout.root(), &stack_id)
        {
            self.active_stack_id = stack_id;
            self.active_pane_id = tab_id;
            return;
        }
        if let Some(pane_id) = self
            .panes
            .iter()
            .find(|pane| pane.id == self.active_pane_id)
            .or_else(|| self.panes.first())
            .map(|pane| pane.id.clone())
            && let Some(stack_id) = find_tab_stack(self.layout.root(), &pane_id)
        {
            let _ = self.layout.focus_stack(&stack_id);
            self.active_stack_id = stack_id;
            self.active_pane_id = pane_id;
        }
    }

    pub(super) fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        if self.panes.len() >= 16 {
            self.status = "Workspace limit: 16 panes".into();
            cx.notify();
            return;
        }

        let Some(closed) = self.closed_tabs.pop_front() else {
            self.status = SharedString::from("No recently closed terminal");
            cx.notify();
            return;
        };
        let id = SharedString::from(format!("terminal-{}", self.next_pane));
        self.next_pane += 1;
        let mut pane = Self::create_pane(
            id.clone(),
            closed.title,
            closed.shell.clone(),
            closed.working_directory,
            PaneServices {
                shell_profiles: &self.shell_profiles,
                ssh_profiles: &self.ssh_profiles,
                task_profiles: &self.settings.task_profiles,
                shell_arguments: &self.settings.shell_arguments,
                shell_environment: &self.settings.shell_environment,
                login_shell: self.settings.login_shell,
                output_events: &self.output_events,
                scrollback_lines: self.settings.scrollback_lines,
                ambiguous_width_is_wide: self.settings.ambiguous_width == 2,
            },
            cx,
        );
        pane.custom_title = closed.custom_title;
        self.layout.insert_tab(
            &self.active_stack_id,
            DockTab::new(id.clone(), pane.title.clone(), pane.shell.clone()),
        );
        self.active_pane_id = id;
        self.panes.push(pane);
        self.status = SharedString::from("Reopened closed terminal");
        self.mark_structure_changed();
        cx.notify();
    }

    pub(super) fn focus_adjacent_pane(
        &mut self,
        direction: i8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.active_stack_id.clone();
        if self.layout.focus_adjacent_stack(&current, direction) {
            self.sync_active_dock_selection();
            if let Some(pane) = self.active_pane() {
                window.focus(&pane.focus, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn resize_nearest_split(
        &mut self,
        axis: DockAxis,
        delta: i16,
        cx: &mut Context<Self>,
    ) {
        let Some((path, ratio)) =
            nearest_split_for_stack(self.layout.root(), &self.active_stack_id, axis, Vec::new())
        else {
            self.status = SharedString::from("No matching pane boundary to resize");
            cx.notify();
            return;
        };
        let ratio = (i32::from(ratio) + i32::from(delta)).clamp(10, 990) as u16;
        if resize_layout_at_path(&mut self.layout, &path, ratio) {
            self.status = SharedString::from("Resized terminal panes");
            self.mark_structure_changed();
            cx.notify();
        }
    }

    pub(super) fn focus_directional_pane(
        &mut self,
        axis: DockAxis,
        toward_second: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stack_id) = directional_stack_neighbor(
            self.layout.root(),
            &self.active_stack_id,
            axis,
            toward_second,
        ) else {
            self.status = SharedString::from("No terminal pane in that direction");
            cx.notify();
            return;
        };
        if self.layout.focus_stack(&stack_id) {
            self.sync_active_dock_selection();
            self.focus_active_terminal_next_frame(window, cx);
            self.mark_structure_changed();
            cx.notify();
        }
    }

    pub(super) fn balance_panes(&mut self, cx: &mut Context<Self>) {
        if balance_layout_splits(&mut self.layout) {
            self.status = SharedString::from("Balanced terminal panes");
            self.mark_structure_changed();
            cx.notify();
        } else {
            self.status = SharedString::from("No split panes to balance");
            cx.notify();
        }
    }

    pub(super) fn move_active_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.layout.apply(&DockCommand::MoveTab {
            stack_id: self.active_stack_id.clone(),
            tab_id: self.active_pane_id.clone(),
            delta,
        }) {
            self.mark_structure_changed();
            cx.notify();
        }
    }

    pub(super) fn move_active_tab_to_adjacent_stack(
        &mut self,
        direction: i8,
        cx: &mut Context<Self>,
    ) {
        if self.layout.apply(&DockCommand::MoveTabToAdjacentStack {
            stack_id: self.active_stack_id.clone(),
            tab_id: self.active_pane_id.clone(),
            direction,
        }) {
            if let Some(stack_id) = find_tab_stack(self.layout.root(), &self.active_pane_id) {
                self.active_stack_id = stack_id;
                let _ = self
                    .layout
                    .select_tab(&self.active_stack_id, &self.active_pane_id);
            }
            self.mark_structure_changed();
            cx.notify();
        }
    }

    pub(super) fn move_navigator_tab(&mut self, target_pane_id: &str, cx: &mut Context<Self>) {
        let Some(source_pane_id) = self.navigator_drag_pane.clone() else {
            return;
        };
        if source_pane_id.as_ref() == target_pane_id {
            return;
        }
        let Some(source_stack) = find_tab_stack(self.layout.root(), &source_pane_id) else {
            return;
        };
        let Some(target_stack) = find_tab_stack(self.layout.root(), target_pane_id) else {
            return;
        };
        let changed = if source_stack == target_stack {
            let Some((source_index, target_index)) = find_stack_tab_indices(
                self.layout.root(),
                &source_stack,
                &source_pane_id,
                target_pane_id,
            ) else {
                return;
            };
            self.layout.apply(&DockCommand::MoveTab {
                stack_id: source_stack.clone(),
                tab_id: source_pane_id.clone(),
                delta: target_index as isize - source_index as isize,
            })
        } else {
            self.layout.move_tab_to_stack(
                source_stack.as_ref(),
                source_pane_id.as_ref(),
                target_stack.as_ref(),
            )
        };
        if changed {
            self.active_stack_id = target_stack;
            self.active_pane_id = source_pane_id;
            self.mark_structure_changed();
            cx.notify();
        }
    }

    pub(super) fn show_rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.active_pane().map(|pane| pane.title.to_string()) else {
            return;
        };
        self.rename_value = title.clone();
        self.rename_input = Self::create_rename_input(title, cx);
        self.rename_open = true;
        cx.notify();
        self.rename_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub(super) fn commit_tab_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .rename_value
            .trim()
            .chars()
            .take(128)
            .collect::<String>();
        if title.is_empty() {
            self.status = SharedString::from("Invalid tab name: enter at least one character");
            cx.notify();
            return;
        }
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.id == self.active_pane_id)
        {
            pane.title = SharedString::from(title);
            pane.custom_title = true;
            self.rename_open = false;
            self.mark_structure_changed();
            self.status = SharedString::from("Renamed terminal tab");
            self.focus_active_terminal_next_frame(window, cx);
            cx.notify();
        }
    }
}
