//! Workspace navigator and pane list.
use super::layout::find_tab_stack;
use super::panes::pane_status_label;
use super::*;

impl TerminalWorkspace {
    pub(super) fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let (arrow, id, label) = if self.navigator_collapsed {
            ("›", "navigator-expand", "Expand navigator")
        } else {
            ("‹", "navigator-collapse", "Collapse navigator")
        };
        let toggle = div()
            .w(px(toolbar::ICON_BUTTON_WIDTH))
            .flex_shrink_0()
            .child(
                Button::new(arrow)
                    .id(id)
                    .accessible_label(label)
                    .secondary()
                    .size(ComponentSize::Small)
                    .full_width(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.navigator_collapsed = !this.navigator_collapsed;
                        this.mark_structure_changed();
                        cx.notify();
                    })),
            );
        if self.navigator_collapsed {
            return div()
                .id("session-navigator-collapsed")
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(theme.border())
                .px_2()
                .pt_2()
                .child(toggle)
                .into_any_element();
        }
        let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let bounds_sink = bounds.clone();
        let bounds_canvas = canvas(
            move |value, _, _| bounds_sink.set(Some(value)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        // Temporarily constrain the sidebar without overwriting the user's preferred width.
        let width = px(f32::from(self.navigator_width))
            .min((window.viewport_size().width - px(160.)).max(px(160.)));
        let filter = self.navigator_query.trim().to_lowercase();
        let mut has_results = false;
        let mut sessions = div()
            .id("session-navigator-tree")
            .accessibility(AccessibilityProps::new(Role::Tree).label("Terminal sessions"))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if !self.settings.named_workspaces.is_empty() {
            sessions = sessions.child(Label::new("Workspaces").muted(true));
            let mut workspaces = self.settings.named_workspaces.iter().collect::<Vec<_>>();
            workspaces.sort_by_key(|workspace| std::cmp::Reverse(workspace.last_opened_ms));
            for workspace in workspaces {
                if !filter.is_empty()
                    && !workspace.label.to_lowercase().contains(&filter)
                    && !workspace.id.to_lowercase().contains(&filter)
                {
                    continue;
                }
                has_results = true;
                let id = workspace.id.clone();
                let active = self
                    .active_named_workspace()
                    .is_some_and(|active| active.id == workspace.id);
                sessions = sessions.child(
                    div()
                        .id(format!("navigator-workspace-{}", workspace.id))
                        .h(px(28.0))
                        .px_2()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(theme.radius.sm))
                        .cursor_pointer()
                        .tab_index(0)
                        .accessibility(
                            AccessibilityProps::new(Role::TreeItem)
                                .label(format!("Workspace {}", workspace.label))
                                .selected(active),
                        )
                        .focus_visible({
                            let ring = theme.ring();
                            move |style| style.border_1().border_color(ring)
                        })
                        .bg(if active {
                            theme.primary().opacity(0.14)
                        } else {
                            theme.background()
                        })
                        .child(if active { "◆" } else { "◇" })
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(workspace.label.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            window.dispatch_action(
                                Box::new(InvokeCommand {
                                    command: format!("named:{id}"),
                                }),
                                cx,
                            );
                        }),
                );
            }
            sessions = sessions.child(Label::new("Sessions").muted(true));
        }
        for pane in &self.panes {
            let Some(stack_id) = find_tab_stack(self.layout.root(), &pane.id) else {
                continue;
            };
            let selected = pane.id == self.active_pane_id;
            let pane_id = pane.id.clone();
            let title = pane.title.clone();
            let remote = pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:");
            let (status_mark, status_color) = if !pane.status.is_running() {
                ("×", theme.danger())
            } else if pane.status.busy {
                ("◐", theme.warning())
            } else if pane.status.dirty {
                ("●", theme.primary())
            } else {
                ("○", theme.success())
            };
            let accessible_status = pane_status_label(&pane.lifecycle, pane.status);
            if !filter.is_empty()
                && !title.to_lowercase().contains(&filter)
                && !pane.shell.to_lowercase().contains(&filter)
                && !accessible_status.to_lowercase().contains(&filter)
            {
                continue;
            }
            has_results = true;
            let drag_pane_id = pane_id.clone();
            let drop_pane_id = pane_id.clone();
            sessions = sessions.child(
                div()
                    .id(format!("navigator-session-{}", pane.id))
                    .h(px(36.0))
                    .px_2()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(theme.radius.sm))
                    .bg(if selected {
                        theme.primary().opacity(0.14)
                    } else {
                        theme.background()
                    })
                    .cursor_pointer()
                    .tab_index(0)
                    .accessibility(
                        AccessibilityProps::new(Role::TreeItem)
                            .label(format!("{title}, {accessible_status}"))
                            .selected(selected),
                    )
                    .focus_visible({
                        let ring = theme.ring();
                        move |style| style.border_1().border_color(ring)
                    })
                    .hover(|style: gpui::StyleRefinement| style.bg(theme.secondary().opacity(0.2)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _| {
                            this.navigator_drag_pane = Some(drag_pane_id.clone());
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.dragging() {
                            this.move_navigator_tab(&drop_pane_id, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.navigator_drag_pane = None),
                    )
                    .child(
                        div()
                            .text_size(px(9.0))
                            .text_color(status_color)
                            .child(status_mark),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(theme.typography.text_sm))
                                    .text_color(theme.foreground())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(theme.muted_foreground())
                                    .child(if remote {
                                        format!("{} · remote · {accessible_status}", pane.shell)
                                    } else {
                                        format!("{} · {accessible_status}", pane.shell)
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_tab(
                            &DockTabSelection::new(stack_id.clone(), pane_id.clone()),
                            window,
                            cx,
                        );
                    })),
            );
        }
        if !has_results && !filter.is_empty() {
            sessions = div()
                .id("navigator-empty")
                .debug_selector(|| "navigator-empty".into())
                .accessibility(
                    AccessibilityProps::new(Role::Status)
                        .label("No matching sessions or workspaces"),
                )
                .px_2()
                .py_1()
                .child(Label::new("No matches").muted(true));
        }
        let sidebar = div()
            .w(width)
            .h_full()
            .px_2()
            .py_2()
            .bg(theme.background())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .text_size(px(theme.typography.text_sm))
                    .text_color(theme.muted_foreground())
                    .child(toggle)
                    .child("Navigator"),
            )
            .child(self.navigator_input.clone())
            .child(sessions);
        div()
            .id("session-navigator")
            .debug_selector(|| "session-navigator".into())
            .relative()
            .w(width + px(5.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .child(bounds_canvas)
            .child(sidebar)
            .child(
                div()
                    .id("session-navigator-resize-handle")
                    .w(px(5.0))
                    .h_full()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .bg(theme.border())
                    .hover(|style: gpui::StyleRefinement| style.bg(theme.primary().opacity(0.65)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {})
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if !event.dragging() {
                            return;
                        }
                        let Some(bounds) = bounds.get() else {
                            return;
                        };
                        let next = f32::from(event.position.x - bounds.origin.x).round().clamp(
                            f32::from(MIN_NAVIGATOR_WIDTH),
                            f32::from(MAX_NAVIGATOR_WIDTH),
                        ) as u16;
                        if next != this.navigator_width {
                            this.navigator_width = next;
                            this.mark_structure_changed();
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }
}
