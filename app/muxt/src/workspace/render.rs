//! Workspace composition and terminal render state.
use super::dock::render_compact_dock_node;
use super::layout::find_stack;
use super::menus::{render_workspace_context_menu, tab_context_menu, terminal_context_menu};
use super::panes::{pane_is_elevated, pane_status_label};
use super::search::visible_search_matches;
use super::*;
use crate::commands::{
    NavigatorQueryChanged, RemoteQueryChanged, RenameQueryChanged, SearchQueryChanged,
    SettingsQueryChanged, SftpQueryChanged, WorkspaceNameChanged,
};
use crate::settings::LinkActivationModifier;
use muxt_terminal::TerminalOptions;

impl TerminalWorkspace {
    fn render_states(&self) -> Vec<PaneRenderState> {
        self.panes
            .iter()
            .map(|pane| {
                let profile_style = pane
                    .shell
                    .strip_prefix("ssh:")
                    .or_else(|| pane.shell.strip_prefix("sftp:"))
                    .and_then(|id| self.ssh_profiles.iter().find(|profile| profile.id == id));
                let (search_matches, active_search_match) = if self.search_open
                    && pane.id == self.active_pane_id
                    && !self.search_matches.is_empty()
                {
                    visible_search_matches(
                        &pane.model.borrow(),
                        &self.search_matches,
                        self.search_index,
                    )
                } else {
                    (Vec::new(), None)
                };
                PaneRenderState {
                    id: pane.id.clone(),
                    title: pane.title.clone(),
                    shell: pane.shell.clone(),
                    status: pane.status,
                    model: pane.model.clone(),
                    input_state: pane.input_state.clone(),
                    focus: pane.focus.clone(),
                    ansi_palette: self.settings.ansi_palette,
                    visual_attention: pane
                        .visual_attention_deadline
                        .is_some_and(|deadline| Instant::now() < deadline),
                    elevated: pane_is_elevated(pane, &self.ssh_profiles),
                    lifecycle: pane.lifecycle.clone(),
                    hovered_link: self
                        .hovered_link
                        .as_ref()
                        .filter(|link| link.pane_id == pane.id)
                        .map(|link| link.uri.clone()),
                    search_matches,
                    active_search_match,
                    accessible_text: SharedString::from(accessible_terminal_text(
                        &pane.model.borrow(),
                    )),
                    link_activation_modifier: match self.settings.link_activation_modifier {
                        LinkActivationModifier::Secondary => TerminalLinkModifier::Secondary,
                        LinkActivationModifier::Alt => TerminalLinkModifier::Alt,
                        LinkActivationModifier::Control => TerminalLinkModifier::Control,
                    },
                    profile_icon: profile_style
                        .and_then(|profile| profile.icon.clone())
                        .map(SharedString::from),
                    profile_color: profile_style.and_then(|profile| profile.color),
                    font_family: SharedString::from(self.settings.terminal_font_family.clone()),
                    font_weight: self.settings.terminal_font_weight,
                    line_height_percent: self.settings.terminal_line_height_percent,
                    ligatures: self.settings.terminal_ligatures,
                    cursor_style: match self.settings.cursor {
                        CursorPreference::Application => None,
                        CursorPreference::Block => Some(TerminalCursorStyle::Block),
                        CursorPreference::Underline => Some(TerminalCursorStyle::Underline),
                        CursorPreference::Bar => Some(TerminalCursorStyle::Bar),
                    },
                }
            })
            .collect()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.status.is_empty() {
            return div().into_any_element();
        }
        let theme = guic::tokens::Theme::global(cx);
        if status_is_actionable(&self.status) {
            div()
                .id("workspace-error-status")
                .accessibility(AccessibilityProps::new(Role::Alert).label(self.status.clone()))
                .w_full()
                .px_2()
                .py_1()
                .border_t_1()
                .border_color(theme.border())
                .bg(theme.background())
                .flex()
                .items_center()
                .gap_2()
                .child(
                    guic::icons::Icon::new(guic::icons::IconName::AlertTriangle)
                        .size(15.)
                        .color(theme.warning())
                        .decorative(true),
                )
                .child(
                    div()
                        .id("status-message")
                        .min_w_0()
                        .flex_1()
                        .max_h(px(72.))
                        .overflow_y_scroll()
                        .child(Label::new(self.status.clone())),
                )
                .child(
                    Button::new("×")
                        .id("status-dismiss")
                        .accessible_label("Dismiss message")
                        .ghost()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.status = SharedString::default();
                            this.focus_active_terminal_next_frame(window, cx);
                            cx.notify();
                        }))
                        .tooltip("Dismiss message"),
                )
                .into_any_element()
        } else {
            div()
                .id("workspace-toast-status")
                .accessibility(AccessibilityProps::new(Role::Status).label(self.status.clone()))
                .absolute()
                .right(px(12.0))
                .bottom(px(12.0))
                .max_w(px(420.0))
                .max_h(px(96.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .rounded(px(theme.radius.md))
                .border_1()
                .border_color(theme.border())
                .bg(theme.background().opacity(0.96))
                .child(Label::new(self.status.clone()))
                .into_any_element()
        }
    }
}

impl Render for TerminalWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_focus_subscriptions(window, cx);
        let availability = self.command_availability();
        if availability != self.menu_availability {
            self.menu_availability = availability;
            self.refresh_application_menus(cx);
        }
        let theme = guic::tokens::Theme::global(cx).clone();
        let panes = self.render_states();
        let input_router = Rc::new(cx.listener(|this, input: &PaneInput, _, cx| {
            this.write_input(input, cx);
        }));
        let selection_router = Rc::new(cx.listener(|this, payload: &PaneSelection, _, cx| {
            this.update_selection(payload, cx);
        }));
        let scroll_router = Rc::new(cx.listener(|this, payload: &PaneScroll, _, cx| {
            this.scroll_viewport(payload, cx);
        }));
        let resize_router = Rc::new(cx.listener(|this, payload: &PaneResize, _, cx| {
            this.resize_pane(payload, cx);
        }));
        let link_router = Rc::new(cx.listener(|this, payload: &PaneLink, _, cx| {
            this.activate_osc_link(payload, cx);
        }));
        let link_hover_router = Rc::new(cx.listener(|this, payload: &PaneLinkHover, _, cx| {
            this.update_hovered_link(payload, cx);
        }));
        let pane_routers = PaneEventRouters {
            input: input_router,
            selection: selection_router,
            scroll: scroll_router,
            resize: resize_router,
            link: link_router,
            link_hover: link_hover_router,
        };
        let dock_command_router: DockCommandRouter =
            Rc::new(cx.listener(|this, command: &DockCommand, window, cx| {
                this.apply_dock_command(command, window, cx);
            }));
        let split_resize_router: SplitResizeRouter =
            Rc::new(cx.listener(|this, resize: &SplitResize, _, cx| {
                let command = DockCommand::ResizeSplit(
                    DockSplitResize::new(resize.stack_id.clone(), resize.axis, resize.ratio)
                        .split_id(resize.split_id.clone()),
                );
                if this.layout.apply(&command) {
                    this.status = SharedString::from("Resized terminal panes");
                    this.mark_structure_changed();
                    cx.notify();
                }
            }));
        let context_menu_router: ContextMenuRouter = Rc::new(cx.listener(
            |this, event: &WorkspaceContextMenuEvent, window, cx| {
                this.handle_context_menu_event(event, window, cx);
            },
        ));
        let palette_open = self.palette_open;
        let command_palette = self.command_palette.clone();
        let terminal_font_size = self.terminal_font_size;
        let blink_visible = self.settings.reduced_motion || self.blink_visible;
        let navigator = if self.navigator_visible {
            self.render_sidebar(window, cx)
        } else {
            div().into_any_element()
        };
        let workspace_context_menu = self.context_menu.as_ref().and_then(|state| {
            let menu = match &state.target {
                WorkspaceContextTarget::Terminal(id) => {
                    terminal_context_menu(panes.iter().find(|pane| pane.id == *id)?)
                }
                WorkspaceContextTarget::Tab(selection) => {
                    let tabs = find_stack(self.layout.root(), selection.stack_id())?;
                    tab_context_menu(tabs, selection.tab_id(), panes.len())?
                }
            };
            Some(render_workspace_context_menu(
                state.anchor,
                menu,
                context_menu_router.clone(),
                self.context_menu_focus.clone(),
            ))
        });
        let workspace_body = if self.pane_zoomed {
            render_terminal_body(
                &self.active_pane_id,
                &panes,
                pane_routers.clone(),
                terminal_font_size,
                blink_visible,
                context_menu_router,
            )
        } else {
            render_compact_dock_node(
                self.layout.root(),
                self.workspace_drag_id,
                window.window_handle().window_id(),
                &panes,
                pane_routers,
                dock_command_router,
                split_resize_router,
                terminal_font_size,
                blink_visible,
                &self.active_pane_id,
                context_menu_router,
                &theme,
            )
        };

        let mut root = div()
            .id("muxt-workspace")
            .text_size(px(theme.typography.text_sm))
            .key_context(if availability.has_selection {
                "MuxtWorkspace TerminalSelection"
            } else {
                "MuxtWorkspace"
            })
            .on_action(cx.listener(|this, action: &InvokeCommand, window, cx| {
                this.execute_command(&action.command, window, cx);
            }))
            .on_action(cx.listener(|this, action: &SearchQueryChanged, _, cx| {
                this.update_search_query(&action.query, cx);
            }))
            .on_action(cx.listener(|this, action: &RenameQueryChanged, _, cx| {
                this.rename_value = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &RemoteQueryChanged, _, cx| {
                this.remote_value = action.query.chars().take(512).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SettingsQueryChanged, _, cx| {
                this.settings_query = action.query.chars().take(128).collect();
                this.settings_view.reset_results();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &WorkspaceNameChanged, _, cx| {
                this.workspace_name_value = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SftpQueryChanged, _, cx| {
                this.sftp_value = action.query.chars().take(255).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &NavigatorQueryChanged, _, cx| {
                this.navigator_query = action.query.chars().take(128).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &ApplySetting, window, cx| {
                this.apply_setting(&action.operation, &action.target, window, cx);
            }))
            .on_action(cx.listener(|this, action: &DropWorkspaceTab, window, cx| {
                let command = DockCommand::DropTab {
                    payload: action.payload.dock.clone(),
                    target: action.target.clone(),
                };
                if action.payload.source_workspace == this.workspace_drag_id {
                    this.apply_dock_command(&command, window, cx);
                } else if this.accept_cross_window_tab(
                    Some(action.payload.source_workspace),
                    &action.payload.dock,
                    &action.target,
                    cx,
                ) {
                    this.sync_active_dock_selection();
                    this.status = SharedString::from("Moved terminal from another window");
                    this.mark_structure_changed();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &DismissPalette, window, cx| {
                this.dismiss_palette(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.dismiss_topmost_transient(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .bg(theme.background())
            .flex()
            .flex_col()
            .when(cfg!(target_os = "windows"), |root| {
                #[cfg(target_os = "windows")]
                let root = root.child(self.render_application_menubar(window, cx));
                root
            })
            .child(self.render_header(window, cx))
            .child(
                div().flex().flex_1().min_h_0().child(navigator).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .debug_selector(|| "workspace-terminal-area".to_string())
                                .flex_1()
                                .min_h_0()
                                .child(workspace_body),
                        )
                        .child(self.render_status(cx)),
                ),
            );
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .child(self.render_info_dialog(window, cx))
                .child(self.render_prompt(window, cx))
                .child(self.render_confirmation(cx)),
        );
        if let Some(menu) = workspace_context_menu {
            root = root.child(menu);
        }
        if palette_open {
            // The scrim owns outside presses; the card shields it from inside
            // presses. Neither can fall through to terminal mouse reporting.
            root = root.child(guic::core::overlay_portal(
                div().absolute().inset_0().child(guic::core::FocusTrap::new(
                    "workspace-command-palette-focus",
                    div()
                        .size_full()
                        .flex()
                        .justify_center()
                        .items_start()
                        .pt((window.viewport_size().height * 0.15).min(px(96.)))
                        .px_6()
                        .child(
                            div()
                                .id("workspace-command-palette-scrim")
                                .debug_selector(|| "workspace-command-palette-scrim".into())
                                .absolute()
                                .inset_0()
                                .occlude()
                                .bg(theme.background().opacity(0.82))
                                .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                                    this.dismiss_palette(window, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(theme.typography.text_sm))
                                .line_height(gpui::relative(1.25))
                                .id("workspace-command-palette-card")
                                .debug_selector(|| "workspace-command-palette-card".into())
                                .w_full()
                                .max_w(px(640.0))
                                .occlude()
                                .child(command_palette),
                        ),
                )),
                guic::core::OverlayPriority::MODAL,
            ));
        }
        root
    }
}

pub(super) fn accessible_terminal_text(model: &TerminalModel) -> String {
    let lines = if model.viewport_offset() > 0 {
        model
            .viewport_lines()
            .into_iter()
            .map(|line| (line.text(), line.is_wrapped()))
            .collect::<Vec<_>>()
    } else {
        model
            .lines()
            .iter()
            .map(|line| (line.text(), line.is_wrapped()))
            .collect::<Vec<_>>()
    };
    let mut text = String::new();
    for (index, (line, wrapped)) in lines.iter().enumerate() {
        text.push_str(line);
        if !wrapped && index + 1 < lines.len() {
            text.push('\n');
        }
        if text.len() >= 16_384 {
            let mut end = 16_384;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            break;
        }
    }
    text
}

pub(super) fn render_terminal_body(
    pane_id: &SharedString,
    panes: &[PaneRenderState],
    routers: PaneEventRouters,
    font_size: u16,
    blink_visible: bool,
    context_menu_router: ContextMenuRouter,
) -> AnyElement {
    let Some(pane) = panes.iter().find(|pane| pane.id == *pane_id) else {
        return Label::new("Missing terminal pane")
            .muted(true)
            .into_any_element();
    };
    let input_id = pane.id.clone();
    let selection_id = pane.id.clone();
    let scroll_id = pane.id.clone();
    let resize_id = pane.id.clone();
    let link_id = pane.id.clone();
    let link_hover_id = pane.id.clone();
    let link_router = routers.link;
    let link_hover_router = routers.link_hover;
    let input_router = routers.input;
    let selection_router = routers.selection;
    let scroll_router = routers.scroll;
    let resize_router = routers.resize;
    let terminal = div()
        .id(format!("terminal-pane-{pane_id}"))
        .debug_selector({
            let pane_id = pane_id.clone();
            move || format!("terminal-pane-{pane_id}")
        })
        .accessibility(
            AccessibilityProps::new(Role::TabPanel)
                .label(format!(
                    "{}, {}",
                    pane.title,
                    pane_status_label(&pane.lifecycle, pane.status)
                ))
                .description(pane.accessible_text.clone())
                .selected(pane.id == *pane_id),
        )
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .child(
            Terminal::from_shared(format!("workspace-terminal-{pane_id}"), pane.model.clone())
                .focusable(pane.focus.clone())
                .input_state(pane.input_state.clone())
                .options(
                    TerminalOptions::default()
                        .clipboard_shortcuts(false)
                        .visible_scrollback(0)
                        .font_size(font_size)
                        .font_weight(pane.font_weight)
                        .line_height_percent(pane.line_height_percent)
                        .ligatures(pane.ligatures)
                        .cursor_style(pane.cursor_style)
                        .blink_visible(blink_visible)
                        .ansi_palette(pane.ansi_palette)
                        .link_activation_modifier(pane.link_activation_modifier)
                        .measured_font()
                        .font_family(pane.font_family.clone()),
                )
                .on_input(move |bytes, window, cx| {
                    input_router(
                        &PaneInput {
                            pane_id: input_id.clone(),
                            bytes: bytes.to_vec(),
                        },
                        window,
                        cx,
                    );
                })
                .on_selection(move |selection, window, cx| {
                    selection_router(
                        &PaneSelection {
                            pane_id: selection_id.clone(),
                            selection: *selection,
                        },
                        window,
                        cx,
                    );
                })
                .on_viewport_scroll(move |delta, window, cx| {
                    scroll_router(
                        &PaneScroll {
                            pane_id: scroll_id.clone(),
                            delta: *delta,
                        },
                        window,
                        cx,
                    );
                })
                .on_resize(move |size, window, cx| {
                    resize_router(
                        &PaneResize {
                            pane_id: resize_id.clone(),
                            size: *size,
                        },
                        window,
                        cx,
                    );
                })
                .on_link(move |uri, window, cx| {
                    link_router(
                        &PaneLink {
                            pane_id: link_id.clone(),
                            uri: uri.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .hovered_link(pane.hovered_link.clone())
                .search_matches(pane.search_matches.clone(), pane.active_search_match)
                .on_link_hover(move |uri, window, cx| {
                    link_hover_router(
                        &PaneLinkHover {
                            pane_id: link_hover_id.clone(),
                            uri: uri.clone(),
                        },
                        window,
                        cx,
                    );
                }),
        );
    let request_pane = pane_id.clone();
    terminal
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            context_menu_router(
                &WorkspaceContextMenuEvent::Open {
                    target: WorkspaceContextTarget::Terminal(request_pane.clone()),
                    anchor: event.position,
                },
                window,
                cx,
            );
        })
        .into_any_element()
}

pub(super) fn needs_client_titlebar(decorations: gpui::Decorations, fullscreen: bool) -> bool {
    cfg!(target_os = "linux")
        && !fullscreen
        && matches!(decorations, gpui::Decorations::Client { .. })
}

pub(super) fn status_is_actionable(status: &str) -> bool {
    let message = status.to_ascii_lowercase();
    [
        "failed",
        "error",
        "not found",
        "invalid",
        "cannot",
        "could not",
        "read-only",
        "reconnecting",
        "requires attention",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}
