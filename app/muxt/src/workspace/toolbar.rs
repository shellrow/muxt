use super::header::toolbar_popover;
use super::*;
use guic::icons::{Icon, IconName};
use guic::prelude::Tooltip;

pub(super) const ICON_BUTTON_WIDTH: f32 = 30.;

#[derive(Clone, Copy)]
pub(super) enum Tool {
    Navigator,
    Files,
    Commands,
    Restore,
    New,
    Split,
    Find,
    More,
}

#[derive(Clone, Copy)]
enum ToolAction {
    Run(WorkspaceCommand),
    Menu(ToolbarMenuKind),
}

impl Tool {
    fn icon(self, color: gpui::Hsla) -> AnyElement {
        // The built-in icon set has no workspace or split-pane symbols.
        let (path, bytes): (&str, &[u8]) = match self {
            Self::New | Self::Find => {
                return Icon::new(if matches!(self, Self::New) {
                    IconName::Plus
                } else {
                    IconName::Search
                })
                .size(15.)
                .color(color)
                .decorative(true)
                .into_any_element();
            }
            Self::Navigator => (
                "navigator",
                include_bytes!("../../../../assets/icons/navigator.svg"),
            ),
            Self::Files => (
                "files",
                include_bytes!("../../../../assets/icons/files.svg"),
            ),
            Self::Commands => (
                "commands",
                include_bytes!("../../../../assets/icons/commands.svg"),
            ),
            Self::Restore => (
                "restore",
                include_bytes!("../../../../assets/icons/restore.svg"),
            ),
            Self::Split => (
                "split",
                include_bytes!("../../../../assets/icons/split.svg"),
            ),
            Self::More => ("more", include_bytes!("../../../../assets/icons/more.svg")),
        };
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let _ = window.paint_svg(
                    bounds,
                    format!("muxt/{path}.svg").into(),
                    Some(bytes),
                    gpui::TransformationMatrix::default(),
                    color,
                    cx,
                );
            },
        )
        .size(px(16.))
        .flex_shrink_0()
        .into_any_element()
    }
}

impl TerminalWorkspace {
    pub(super) fn toolbar_control(
        &self,
        tool: Tool,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ToolAction::{Menu, Run};
        use WorkspaceCommand as Command;
        let (id, text, label, action) = match tool {
            Tool::Navigator => (
                "navigator",
                "",
                if self.navigator_visible {
                    "Hide navigator"
                } else {
                    "Show navigator"
                },
                Run(Command::ToggleNavigator),
            ),
            Tool::Files => (
                "files",
                "",
                "Open file explorer",
                Run(Command::OpenLocalFiles),
            ),
            Tool::Commands => (
                "commands",
                "Commands",
                "Command palette",
                Run(Command::ShowPalette),
            ),
            Tool::Restore => (
                "restore",
                "Restore",
                "Restore pane layout",
                Run(Command::TogglePaneZoom),
            ),
            Tool::New => (
                "new-terminal",
                "New",
                "New terminal with profile",
                Menu(ToolbarMenuKind::NewTerminal),
            ),
            Tool::Split => (
                "split",
                "Split",
                "Split terminal",
                Menu(ToolbarMenuKind::Split),
            ),
            Tool::Find => (
                "find",
                "Find",
                "Search terminal history",
                Run(Command::Search),
            ),
            Tool::More => (
                "more",
                "More",
                "More terminal actions",
                Menu(ToolbarMenuKind::More),
            ),
        };
        let theme = guic::tokens::Theme::global(cx);
        let metrics = ComponentSize::Small.control_metrics(theme);
        let open = match action {
            Run(Command::ToggleNavigator) => self.navigator_visible,
            Run(Command::TogglePaneZoom) => self.pane_zoomed,
            Run(Command::Search) => self.search_open,
            Run(_) => false,
            Menu(menu) => self.toolbar_menu == Some(menu),
        };
        let shortcut = match action {
            Run(command) => self.settings.display_binding_for(command),
            Menu(_) => None,
        };
        let hint = shortcut
            .as_ref()
            .map_or_else(|| label.to_owned(), |keys| format!("{label} ({keys})"));
        let mut accessibility = AccessibilityProps::new(Role::Button).label(label);
        if matches!(action, Menu(_)) || matches!(tool, Tool::Find | Tool::Navigator) {
            accessibility = accessibility.expanded(open);
        }
        let show_text = !compact && !text.is_empty();
        let hover = theme.secondary().opacity(0.65);
        let ring = theme.ring();
        let mut button = div()
            .id(format!("toolbar-{id}"))
            .debug_selector(move || format!("guic-button-toolbar-{id}"))
            .accessibility(accessibility)
            .tab_index(0)
            .cursor_pointer()
            .h(metrics.height)
            .when(show_text, |button| button.px(px(8.)))
            .when(!show_text, |button| button.w(px(ICON_BUTTON_WIDTH)))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .rounded(px(theme.radius.sm))
            .border_1()
            .border_color(theme.border().opacity(0.))
            .when(open, |button| {
                button
                    .bg(theme.primary().opacity(0.16))
                    .border_color(theme.primary().opacity(0.55))
            })
            .focus_visible(move |style| style.border_color(ring))
            .hover(move |style| style.bg(hover))
            .text_size(metrics.font_size)
            .text_color(theme.foreground())
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(tool.icon(theme.foreground()))
            .when(show_text, |button| button.child(text))
            .on_click(cx.listener(move |this, _, window, cx| match action {
                Run(Command::Search) if this.search_open => {
                    this.search_open = false;
                    this.focus_active_terminal_next_frame(window, cx);
                    cx.notify();
                }
                Run(command) => {
                    this.execute_command(command.id(), window, cx);
                    if matches!(tool, Tool::Navigator | Tool::Restore) {
                        this.focus_active_terminal_next_frame(window, cx);
                    }
                }
                Menu(menu) => this.toggle_toolbar_menu(menu, window, cx),
            }));
        if matches!(tool, Tool::Commands)
            && show_text
            && let Some(keys) = shortcut
        {
            button = button.child(
                div()
                    .max_w(px(110.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground())
                    .child(keys),
            );
        }
        if matches!(tool, Tool::New | Tool::Split) && !compact {
            button = button.child(
                Icon::new(IconName::ChevronDown)
                    .size(12.)
                    .color(theme.muted_foreground())
                    .decorative(true),
            );
        }
        let trigger = Tooltip::new(button, hint).id(format!("toolbar-{id}-tooltip"));
        let bounds = Rc::new(Cell::new(None));
        let content = match action {
            Menu(_) if open => Some(self.render_toolbar_menu(false, bounds.clone(), cx)),
            Run(Command::Search) if open => Some(self.render_search(window, bounds.clone(), cx)),
            _ => None,
        };
        toolbar_popover(
            trigger,
            content,
            bounds,
            matches!(tool, Tool::More | Tool::Find),
        )
        .into_any_element()
    }
}
