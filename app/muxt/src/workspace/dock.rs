//! Dock rendering, tab strips, and drop targets.
use super::layout::edge_stack_id;
use super::panes::pane_status_label;
use super::render::render_terminal_body;
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_compact_dock_node(
    node: &DockNode,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    resize_router: SplitResizeRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    render_compact_dock_node_at_path(
        node,
        workspace_drag_id,
        window_id,
        panes,
        pane_routers,
        command_router,
        resize_router,
        font_size,
        blink_visible,
        active_pane_id,
        context_menu_router,
        theme,
        Vec::new(),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_compact_dock_node_at_path(
    node: &DockNode,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    resize_router: SplitResizeRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
    path: Vec<bool>,
) -> AnyElement {
    match node {
        DockNode::Tabs(tabs) => render_compact_tab_stack(
            tabs,
            workspace_drag_id,
            window_id,
            panes,
            pane_routers,
            command_router,
            font_size,
            blink_visible,
            active_pane_id,
            context_menu_router,
            theme,
        ),
        DockNode::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let bounds = Rc::new(Cell::new(None::<Bounds<gpui::Pixels>>));
            let bounds_sink = bounds.clone();
            let bounds_canvas = canvas(
                move |value, _, _| bounds_sink.set(Some(value)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();
            let first_share = f32::from(*ratio) / 1000.0;
            let second_share = 1.0 - first_share;
            let mut first_path = path.clone();
            first_path.push(false);
            let mut second_path = path.clone();
            second_path.push(true);
            let first_element = render_compact_dock_node_at_path(
                first,
                workspace_drag_id,
                window_id,
                panes,
                pane_routers.clone(),
                command_router.clone(),
                resize_router.clone(),
                font_size,
                blink_visible,
                active_pane_id,
                context_menu_router.clone(),
                theme,
                first_path,
            );
            let second_element = render_compact_dock_node_at_path(
                second,
                workspace_drag_id,
                window_id,
                panes,
                pane_routers,
                command_router,
                resize_router.clone(),
                font_size,
                blink_visible,
                active_pane_id,
                context_menu_router,
                theme,
                second_path,
            );
            let handle_split_id = id.clone();
            let handle_stack_id = edge_stack_id(first, false);
            let handle_bounds = bounds;
            let handle_axis = *axis;
            let handle = div()
                .id(format!("terminal-split-handle-{handle_split_id}"))
                .tab_index(0)
                .accessibility(
                    AccessibilityProps::new(Role::Slider)
                        .label("Terminal pane splitter")
                        .description("Use the pane resize keyboard shortcuts for precise resizing")
                        .numeric_value(f64::from(*ratio))
                        .numeric_range(10.0, 990.0),
                )
                .focus_visible({
                    let ring = theme.ring();
                    move |style| style.bg(ring)
                })
                .flex_shrink_0()
                .bg(theme.border())
                .hover(|style: gpui::StyleRefinement| style.bg(theme.primary().opacity(0.65)))
                .on_mouse_down(MouseButton::Left, |_, _, _| {})
                .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                    if !event.dragging() {
                        return;
                    }
                    let Some(bounds) = handle_bounds.get() else {
                        return;
                    };
                    let ratio = match handle_axis {
                        DockAxis::Horizontal => {
                            let width = f32::from(bounds.size.width).max(1.0);
                            (f32::from(event.position.x - bounds.origin.x) / width * 1000.0) as u16
                        }
                        DockAxis::Vertical => {
                            let height = f32::from(bounds.size.height).max(1.0);
                            (f32::from(event.position.y - bounds.origin.y) / height * 1000.0) as u16
                        }
                    }
                    .clamp(10, 990);
                    resize_router(
                        &SplitResize {
                            split_id: handle_split_id.clone(),
                            stack_id: handle_stack_id.clone(),
                            axis: handle_axis,
                            ratio,
                        },
                        window,
                        cx,
                    );
                });
            let (first_container, handle, second_container, root) = match axis {
                DockAxis::Horizontal => (
                    div().flex_basis(relative(first_share)).h_full(),
                    handle.w(px(5.0)).h_full().cursor_col_resize(),
                    div().flex_basis(relative(second_share)).h_full(),
                    div().flex_row(),
                ),
                DockAxis::Vertical => (
                    div().flex_basis(relative(first_share)).w_full(),
                    handle.h(px(5.0)).w_full().cursor_row_resize(),
                    div().flex_basis(relative(second_share)).w_full(),
                    div().flex_col(),
                ),
            };
            root.relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .child(bounds_canvas)
                .child(
                    first_container
                        .flex_shrink_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(first_element),
                )
                .child(handle)
                .child(
                    second_container
                        .flex_shrink_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(second_element),
                )
                .into_any_element()
        }
    }
}

#[derive(gpui::IntoElement)]
struct TabStrip {
    strip: gpui::Stateful<gpui::Div>,
    active: usize,
    tab_id: SharedString,
}

impl gpui::RenderOnce for TabStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Scope scrolling to the stack. A terminal repaint must not snap back
        // while the user is scrolling through the other tabs.
        let state = window.use_state(cx, |_, _| (gpui::ScrollHandle::new(), None));
        let scroll = state.read(cx).0.clone();
        let strip = self.strip.track_scroll(&scroll);
        div()
            .on_children_prepainted(move |_, window, cx| {
                let Some(tab) = scroll.bounds_for_item(self.active) else {
                    return;
                };
                let viewport = scroll.bounds();
                let geometry = (
                    self.tab_id.clone(),
                    tab.left() - viewport.left(),
                    tab.size.width,
                    viewport.size.width,
                );
                state.update(cx, |(_, last), _| {
                    if last.as_ref() == Some(&geometry) {
                        return;
                    }
                    *last = Some(geometry);
                    let offset = scroll.offset().x;
                    if tab.left() + offset < viewport.left()
                        || tab.right() + offset > viewport.right()
                    {
                        scroll.scroll_to_item(self.active);
                        window.request_animation_frame();
                    }
                });
            })
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .child(strip)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_compact_tab_stack(
    tabs: &DockTabs,
    workspace_drag_id: u64,
    window_id: gpui::WindowId,
    panes: &[PaneRenderState],
    pane_routers: PaneEventRouters,
    command_router: DockCommandRouter,
    font_size: u16,
    blink_visible: bool,
    active_pane_id: &SharedString,
    context_menu_router: ContextMenuRouter,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    let active_index = tabs.active_tab_index();
    let can_close = panes.len() > 1;
    let tab_strip = tabs.tabs().iter().enumerate().fold(
        div()
            .id(format!("compact-tab-strip-{}", tabs.id()))
            .bg(theme.muted())
            .h(px(32.0))
            .min_w_0()
            .w_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .px_1()
            .border_b_1()
            .border_color(theme.border())
            .overflow_x_scroll(),
        |strip, (index, tab)| {
            let selected = index == active_index;
            let globally_active = tab.id() == active_pane_id;
            let pane = panes.iter().find(|pane| pane.id == *tab.id());
            let display_title = pane.map_or_else(
                || tab.title().clone(),
                |pane| {
                    pane.profile_icon.as_ref().map_or_else(
                        || pane.title.clone(),
                        |icon| SharedString::from(format!("{icon} {}", pane.title)),
                    )
                },
            );
            let status = pane.map(|pane| pane.status);
            let remote = pane.is_some_and(|pane| {
                pane.shell.starts_with("ssh:") || pane.shell.starts_with("sftp:")
            });
            let elevated = pane.is_some_and(|pane| pane.elevated);
            let mut status_label = pane.map_or_else(
                || "unavailable".to_string(),
                |pane| pane_status_label(&pane.lifecycle, pane.status),
            );
            if pane.is_some_and(|pane| pane.visual_attention) {
                status_label.push_str(", bell attention");
            }
            if tab.is_pinned() {
                status_label.push_str(", pinned");
            }
            let stack_id = tabs.id().clone();
            let tab_id = tab.id().clone();
            let select = DockTabSelection::new(stack_id.clone(), tab_id.clone());
            let select_router = command_router.clone();
            let drag_payload = WorkspaceDockDrag {
                source_workspace: workspace_drag_id,
                dock: DockDragPayload {
                    source_dock_id: Some(SharedString::from(format!(
                        "muxt-workspace-{workspace_drag_id}"
                    ))),
                    source_window_id: Some(window_id),
                    stack_id: stack_id.clone(),
                    tab_id: tab_id.clone(),
                },
            };
            let mut chip = div()
                .id(format!("compact-tab-{}-{}", tabs.id(), tab.id()))
                .h(px(31.0))
                .max_w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .pl(px(10.0))
                .pr(if can_close && !tab.is_pinned() {
                    px(2.0)
                } else {
                    px(10.0)
                })
                .text_color(if selected {
                    theme.foreground()
                } else {
                    theme.muted_foreground()
                })
                .when(selected, |chip| chip.font_weight(gpui::FontWeight::MEDIUM))
                .when(!selected, |chip| {
                    chip.hover(|style| {
                        style
                            .bg(theme.secondary().opacity(0.4))
                            .text_color(theme.foreground())
                    })
                })
                .bg(if selected {
                    theme.background()
                } else {
                    theme.muted()
                })
                .border_b_2()
                .border_color(if globally_active {
                    pane.and_then(|pane| pane.profile_color).map_or_else(
                        || theme.primary(),
                        |[red, green, blue]| {
                            rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
                                .into()
                        },
                    )
                } else {
                    theme.border().opacity(0.0)
                })
                .cursor_pointer()
                .accessibility(
                    AccessibilityProps::new(Role::Tab)
                        .label(format!(
                            "{}, {status_label}{}{}",
                            display_title,
                            if remote { ", remote" } else { "" },
                            if elevated { ", elevated" } else { "" },
                        ))
                        .selected(selected),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(180.0))
                        .truncate()
                        .text_ellipsis_middle()
                        .child(display_title.clone()),
                )
                .when(tab.is_pinned(), |chip| {
                    chip.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .text_color(theme.muted_foreground())
                            .child("Pinned"),
                    )
                })
                .on_click(move |_, window, cx| {
                    select_router(&DockCommand::SelectTab(select.clone()), window, cx);
                })
                .on_drag(drag_payload, |payload, _, _, cx| {
                    cx.new(|_| payload.clone())
                });
            if remote {
                chip = chip.child(
                    div()
                        .text_color(theme.accent())
                        .text_size(px(10.0))
                        .child("↗"),
                );
            }
            if elevated {
                chip = chip.child(
                    div()
                        .text_color(theme.warning())
                        .text_size(px(10.0))
                        .child("#"),
                );
            }
            if let Some(status) = status {
                let (indicator, color) = if !status.is_running() {
                    ("●", theme.danger())
                } else if status.busy {
                    ("●", theme.warning())
                } else if status.dirty {
                    ("●", theme.primary())
                } else {
                    ("", theme.success())
                };
                if !indicator.is_empty() {
                    chip = chip.child(div().text_color(color).text_size(px(10.0)).child(indicator));
                }
            }
            if pane.is_some_and(|pane| pane.visual_attention) {
                chip = chip.child(
                    div()
                        .text_color(theme.warning())
                        .text_size(px(11.0))
                        .child("◉"),
                );
            }
            if can_close && !tab.is_pinned() {
                let close_router = command_router.clone();
                let close = DockTabSelection::new(stack_id, tab_id);
                chip = chip.child(
                    div()
                        .id(format!("compact-tab-close-{}-{}", tabs.id(), tab.id()))
                        .debug_selector({
                            let stack_id = tabs.id().clone();
                            let tab_id = tab.id().clone();
                            move || format!("compact-tab-close-{stack_id}-{tab_id}")
                        })
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex_shrink_0()
                        .rounded(px(theme.radius.md))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if selected {
                            theme.foreground()
                        } else {
                            theme.muted_foreground()
                        })
                        .cursor_pointer()
                        .accessibility(
                            AccessibilityProps::new(Role::Button)
                                .label(format!("Close {display_title}")),
                        )
                        .hover(|style: gpui::StyleRefinement| {
                            style.bg(theme.secondary()).text_color(theme.foreground())
                        })
                        .child(
                            guic::icons::Icon::new(guic::icons::IconName::X)
                                .size(12.0)
                                .decorative(true),
                        )
                        .on_click(move |_, window, cx| {
                            close_router(&DockCommand::CloseTab(close.clone()), window, cx);
                            cx.stop_propagation();
                        }),
                );
            }
            let router = context_menu_router.clone();
            let selection = DockTabSelection::new(tabs.id().clone(), tab.id().clone());
            strip.child(
                chip.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    router(
                        &WorkspaceContextMenuEvent::Open {
                            target: WorkspaceContextTarget::Tab(selection.clone()),
                            anchor: event.position,
                        },
                        window,
                        cx,
                    );
                }),
            )
        },
    );
    let body = tabs.active().map_or_else(
        || div().size_full().into_any_element(),
        |tab| {
            render_terminal_body(
                tab.id(),
                panes,
                pane_routers,
                font_size,
                blink_visible,
                context_menu_router,
            )
        },
    );
    let group = SharedString::from(format!("compact-dock-drop-group-{}", tabs.id()));
    let mut stack = div()
        .id(format!("compact-dock-stack-{}", tabs.id()))
        .group(group.clone())
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(TabStrip {
            strip: tab_strip,
            active: active_index,
            tab_id: tabs
                .active()
                .map(|tab| tab.id().clone())
                .unwrap_or_default(),
        })
        .child(div().flex_1().min_h_0().child(body));
    for zone in [
        DockDropZone::Center,
        DockDropZone::Left,
        DockDropZone::Right,
        DockDropZone::Top,
        DockDropZone::Bottom,
    ] {
        stack = stack.child(render_compact_drop_zone(
            tabs.id().clone(),
            zone,
            group.clone(),
            theme,
        ));
    }
    stack.into_any_element()
}

fn render_compact_drop_zone(
    stack_id: SharedString,
    zone: DockDropZone,
    group: SharedString,
    theme: &guic::tokens::Theme,
) -> AnyElement {
    let zone_name = match zone {
        DockDropZone::Center => "center",
        DockDropZone::Left => "left",
        DockDropZone::Right => "right",
        DockDropZone::Top => "top",
        DockDropZone::Bottom => "bottom",
    };
    let mut target = div()
        .id(format!("compact-dock-drop-{stack_id}-{zone_name}"))
        .invisible()
        .absolute()
        .border_1()
        .border_color(theme.primary())
        .bg(theme.primary().opacity(0.16))
        .group_drag_over::<WorkspaceDockDrag>(group, |style| style.visible())
        .on_drop(move |payload: &WorkspaceDockDrag, window, cx| {
            window.dispatch_action(
                Box::new(DropWorkspaceTab {
                    payload: payload.clone(),
                    target: DockDropTarget {
                        stack_id: stack_id.clone(),
                        zone,
                        new_stack_id: format!("{}-{}-{zone_name}", stack_id, payload.dock.tab_id)
                            .into(),
                    },
                }),
                cx,
            );
        });
    target = match zone {
        DockDropZone::Center => target
            .left(relative(0.25))
            .right(relative(0.25))
            .top(relative(0.25))
            .bottom(relative(0.25)),
        DockDropZone::Left => target.left_0().top_0().bottom_0().w(relative(0.25)),
        DockDropZone::Right => target.right_0().top_0().bottom_0().w(relative(0.25)),
        DockDropZone::Top => target.top_0().left_0().right_0().h(relative(0.25)),
        DockDropZone::Bottom => target.bottom_0().left_0().right_0().h(relative(0.25)),
    };
    target.into_any_element()
}
