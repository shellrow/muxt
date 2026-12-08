use super::*;
use guic::core::{FocusTrap, OverlayFocus, OverlayPriority, overlay_portal};
use guic::prelude::{Select, SelectItem, Switch};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Category {
    #[default]
    General,
    Appearance,
    Terminal,
    Profiles,
    Keyboard,
    Advanced,
}

impl Category {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Appearance,
        Self::Terminal,
        Self::Profiles,
        Self::Keyboard,
        Self::Advanced,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::Profiles => "SSH Profiles",
            Self::Keyboard => "Keyboard Shortcuts",
            Self::Advanced => "Advanced",
        }
    }
}

#[derive(Default)]
pub(super) struct SettingsView {
    category: Category,
    category_menu: bool,
    scroll: gpui::ScrollHandle,
    feedback: Option<SharedString>,
    profile_options: Option<String>,
    binding_editor: Option<(WorkspaceCommand, Entity<TextInput>)>,
}

impl SettingsView {
    pub(super) fn reset_results(&mut self) {
        self.scroll.set_offset(Default::default());
        self.category_menu = false;
        self.binding_editor = None;
        self.profile_options = None;
    }
}

fn matches_query(query: &str, category: Category, title: &str, description: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let text = format!("{} {title} {description}", category.title()).to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

fn action_button(label: &'static str, operation: &'static str, target: &str) -> Button {
    let target = target.to_owned();
    Button::new(label)
        .id(format!("settings-{operation}-{target}-{label}"))
        .accessible_label(match operation {
            "font.decrease" => "Decrease font size",
            "font.increase" => "Increase font size",
            _ => label,
        })
        .secondary()
        .size(ComponentSize::Small)
        .on_click(move |_, window, cx| {
            window.dispatch_action(
                Box::new(ApplySetting {
                    operation: operation.into(),
                    target: target.clone(),
                }),
                cx,
            )
        })
}

fn choices(
    operation: &'static str,
    current: &str,
    options: &[(&'static str, &'static str)],
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .children(options.iter().map(|&(id, label)| {
            let button = action_button(label, operation, id);
            if id == current {
                button.primary()
            } else {
                button
            }
        }))
        .into_any_element()
}

fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(20.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

struct SettingsRows<'a> {
    category: Category,
    query: &'a str,
    theme: &'a guic::tokens::Theme,
    items: Vec<AnyElement>,
}

impl SettingsRows<'_> {
    fn row(&mut self, name: &str, description: &str, control: impl IntoElement) {
        if matches_query(self.query, self.category, name, description) {
            self.items.push(
                div()
                    .w_full()
                    .min_w_0()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_b_1()
                    .border_color(self.theme.border())
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(Label::new(description.to_owned()).muted(true))
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .child(control),
                    )
                    .into_any_element(),
            );
        }
    }

    fn toggle(
        &mut self,
        name: &'static str,
        description: &'static str,
        operation: &'static str,
        checked: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !matches_query(self.query, self.category, name, description) {
            return;
        }
        let focus = window
            .use_keyed_state(format!("settings-focus-{operation}"), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let control = Switch::new(operation)
            .label(name)
            .checked(checked)
            .focusable(focus)
            .on_toggle(move |_, window, cx| {
                window.dispatch_action(
                    Box::new(ApplySetting {
                        operation: operation.into(),
                        target: String::new(),
                    }),
                    cx,
                )
            });
        self.items.push(
            div()
                .w_full()
                .min_w_0()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .border_b_1()
                .border_color(self.theme.border())
                .child(control)
                .child(div().pl(px(46.)).child(Label::new(description).muted(true)))
                .into_any_element(),
        );
    }
}

impl TerminalWorkspace {
    fn select_settings_category(&mut self, category: Category, cx: &mut Context<Self>) {
        self.settings_view.reset_results();
        self.settings_view.category = category;
        self.settings_query.clear();
        self.settings_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub(super) fn render_settings_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let viewport = window.viewport_size();
        let width = (viewport.width - px(24.))
            .min((viewport.width * 0.84).max(px(680.)))
            .min(px(1120.))
            .max(px(1.));
        let height = (viewport.height - px(24.))
            .min((viewport.height * 0.84).max(px(480.)))
            .min(px(860.))
            .max(px(1.));
        let compact = width < px(660.);
        let query = self.settings_query.trim().to_lowercase();
        let mut results = div().w_full().min_w_0().flex().flex_col().pb_4();
        let mut found = false;
        for category in Category::ALL {
            if query.is_empty() && self.settings_view.category != category {
                continue;
            }
            let mut rows = SettingsRows {
                category,
                query: &query,
                theme: &theme,
                items: Vec::new(),
            };
            self.settings_rows(&mut rows, window, cx);
            if !rows.items.is_empty() {
                found = true;
                results = results.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .pt_3()
                        .child(heading(category.title()))
                        .children(rows.items),
                );
            }
        }
        if !found {
            results = results.child(
                div()
                    .py_4()
                    .debug_selector(|| "settings-empty".into())
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(heading("No matching settings"))
                    .child(
                        Button::new("Clear search")
                            .ghost()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_settings_category(this.settings_view.category, cx);
                                this.settings_search_input
                                    .read(cx)
                                    .focus_handle(cx)
                                    .focus(window, cx);
                            })),
                    ),
            );
        }

        let nav = Category::ALL
            .into_iter()
            .map(|category| {
                let selected = query.is_empty() && self.settings_view.category == category;
                div()
                    .id(format!("settings-nav-{}", category.title()))
                    .debug_selector(move || format!("settings-nav-{}", category.title()))
                    .accessibility(
                        AccessibilityProps::new(Role::Button)
                            .label(category.title())
                            .selected(selected),
                    )
                    .tab_index(0)
                    .cursor_pointer()
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .border_l_2()
                    .border_color(if selected {
                        theme.primary()
                    } else {
                        theme.muted()
                    })
                    .when(selected, |el| {
                        el.bg(theme.secondary())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .hover(|style| style.bg(theme.secondary()))
                    .focus_visible(|style| style.border_color(theme.ring()))
                    .child(category.title())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_settings_category(category, cx)
                    }))
            })
            .collect::<Vec<_>>();
        let navigation = if compact {
            Select::new("settings-category")
                .accessible_label("Settings category")
                .size(ComponentSize::Small)
                .overlay_priority(OverlayPriority::MODAL + 1)
                .items(
                    Category::ALL
                        .iter()
                        .map(|c| SelectItem::new(c.title(), c.title()))
                        .collect(),
                )
                .selected(Category::ALL.iter().position(|category| {
                    query.is_empty() && *category == self.settings_view.category
                }))
                .placeholder("Search results")
                .expanded(
                    self.settings_view.category_menu
                        && self.profile_dialog.is_none()
                        && self.pending_confirmation.is_none(),
                )
                .on_toggle(cx.listener(|this, open, _, cx| {
                    this.settings_view.category_menu = *open;
                    cx.notify();
                }))
                .on_select(cx.listener(|this, index, _, cx| {
                    this.select_settings_category(Category::ALL[*index], cx)
                }))
                .into_any_element()
        } else {
            div()
                .id("settings-navigation")
                .w(px(180.))
                .h_full()
                .flex_shrink_0()
                .min_h_0()
                .overflow_y_scroll()
                .bg(theme.muted())
                .border_r_1()
                .border_color(theme.border())
                .p_2()
                .child(div().flex().flex_col().gap_1().children(nav))
                .into_any_element()
        };
        let results = div()
            .id("settings-results")
            .debug_selector(|| "settings-results".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.settings_view.scroll)
            .px(if compact { px(12.) } else { px(24.) })
            .child(results);
        let body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(compact, |el| el.flex_col())
            .child(if compact {
                div().px_3().py_1().child(navigation).into_any_element()
            } else {
                navigation
            })
            .child(results);
        let card = div()
            .id("settings-card")
            .debug_selector(|| "settings-card".into())
            .accessibility(AccessibilityProps::new(Role::Dialog).label("Settings"))
            .occlude()
            .w(width)
            .h(height)
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme.border())
            .bg(theme.background())
            .text_color(theme.foreground())
            .shadow_xl()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(theme.border())
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(
                        Button::new("Close")
                            .id("settings-close")
                            .ghost()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.info_dialog = None;
                                this.focus_active_terminal_next_frame(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border())
                    .child(self.settings_search_input.clone()),
            )
            .child(body)
            .children(
                self.settings_view
                    .feedback
                    .as_ref()
                    .map(|msg| div().px_3().py_1().child(msg.clone())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border())
                    .child(
                        Button::new("Open JSON")
                            .id("settings-open-json")
                            .ghost()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, _, cx| match settings_path() {
                                Ok(path) => cx.open_with_system(&path),
                                Err(error) => this.settings_feedback(
                                    format!("Could not open settings: {error}"),
                                    cx,
                                ),
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("Import…")
                            .id("settings-import")
                            .secondary()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, _, cx| this.import_settings(cx))),
                    )
                    .child(
                        Button::new("Export…")
                            .id("settings-export")
                            .secondary()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, _, cx| this.export_settings(cx))),
                    ),
            );
        let scrim = div()
            .id("settings-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::black().opacity(0.46))
            .on_click(cx.listener(|this, _, window, cx| {
                this.info_dialog = None;
                this.focus_active_terminal_next_frame(window, cx);
                cx.notify();
            }));
        let surface = gpui::anchored()
            .position(gpui::point(px(0.), px(0.)))
            .position_mode(gpui::AnchoredPositionMode::Window)
            .child(FocusTrap::new(
                "settings-trap",
                div()
                    .relative()
                    .w(viewport.width)
                    .h(viewport.height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(scrim)
                    .child(card),
            ));
        OverlayFocus::new(
            "settings-focus",
            overlay_portal(surface, OverlayPriority::MODAL),
        )
        .autofocus(Some(self.settings_search_input.read(cx).focus_handle(cx)))
        .into_any_element()
    }

    fn settings_rows(
        &self,
        rows: &mut SettingsRows<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = &self.settings;
        match rows.category {
            Category::General => {
                for (name, description, operation, checked) in [
                    (
                        "Show navigator",
                        "Display the workspace navigator beside terminal panes.",
                        "navigator.toggle",
                        self.navigator_visible,
                    ),
                    (
                        "Confirm before closing",
                        "Ask for confirmation before closing a running session.",
                        "close_confirmation.toggle",
                        s.confirm_close_running,
                    ),
                    (
                        "Confirm multiline paste",
                        "Preview clipboard text containing multiple lines before sending it to a terminal.",
                        "paste_confirmation.toggle",
                        s.confirm_multiline_paste,
                    ),
                    (
                        "Copy on select",
                        "Copy selected terminal text to the system clipboard automatically.",
                        "copy_on_select.toggle",
                        s.copy_on_select,
                    ),
                    (
                        "Terminal notifications",
                        "Show notifications sent by terminals in background panes.",
                        "notifications.toggle",
                        s.terminal_notifications,
                    ),
                ] {
                    rows.toggle(name, description, operation, checked, window, cx);
                }
            }
            Category::Appearance => {
                let theme = match s.theme {
                    ThemePreference::Dark => "dark",
                    ThemePreference::Light => "light",
                    ThemePreference::HighContrastDark => "contrast-dark",
                    ThemePreference::HighContrastLight => "contrast-light",
                };
                rows.row(
                    "Color theme",
                    "Choose the appearance of the workspace.",
                    choices(
                        "theme.set",
                        theme,
                        &[
                            ("dark", "Dark"),
                            ("light", "Light"),
                            ("contrast-dark", "High contrast dark"),
                            ("contrast-light", "High contrast light"),
                        ],
                    ),
                );
                rows.row(
                    "Font size",
                    &format!(
                        "Size of terminal text in points. The current font family is {}.",
                        if s.terminal_font_family.is_empty() {
                            "system monospace"
                        } else {
                            &s.terminal_font_family
                        }
                    ),
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            action_button("−", "font.decrease", "")
                                .disabled(self.terminal_font_size <= 8),
                        )
                        .child(format!("{} pt", self.terminal_font_size))
                        .child(
                            action_button("+", "font.increase", "")
                                .disabled(self.terminal_font_size >= 48),
                        )
                        .child(action_button("Reset", "font.reset", "")),
                );
                rows.row(
                    "Font weight",
                    &format!(
                        "The terminal currently uses a font weight of {}.",
                        s.terminal_font_weight
                    ),
                    choices(
                        "font.weight",
                        &s.terminal_font_weight.to_string(),
                        &[
                            ("300", "Light"),
                            ("400", "Regular"),
                            ("600", "Semibold"),
                            ("700", "Bold"),
                        ],
                    ),
                );
                rows.row(
                    "Line height",
                    &format!(
                        "Terminal row height is {}% of the font size.",
                        s.terminal_line_height_percent
                    ),
                    choices(
                        "font.line_height",
                        &s.terminal_line_height_percent.to_string(),
                        &[
                            ("100", "100%"),
                            ("110", "110%"),
                            ("125", "125%"),
                            ("150", "150%"),
                        ],
                    ),
                );
                rows.toggle(
                    "Font ligatures",
                    "Combine supported character sequences into a single glyph.",
                    "font.ligatures",
                    s.terminal_ligatures,
                    window,
                    cx,
                );
                rows.toggle(
                    "Reduced motion",
                    "Reduce animation and blinking in the terminal.",
                    "motion.toggle",
                    s.reduced_motion,
                    window,
                    cx,
                );
            }
            Category::Terminal => {
                #[cfg(unix)]
                rows.toggle(
                    "Login shell",
                    "Load your shell’s login environment when opening a local terminal.",
                    "login_shell.toggle",
                    s.login_shell,
                    window,
                    cx,
                );
                let cursor = match s.cursor {
                    CursorPreference::Application => "application",
                    CursorPreference::Block => "block",
                    CursorPreference::Underline => "underline",
                    CursorPreference::Bar => "bar",
                };
                rows.row(
                    "Cursor style",
                    "Choose the shape of the terminal cursor.",
                    choices(
                        "cursor.set",
                        cursor,
                        &[
                            ("application", "Application default"),
                            ("block", "Block"),
                            ("underline", "Underline"),
                            ("bar", "Bar"),
                        ],
                    ),
                );
                rows.toggle(
                    "Visual bell",
                    "Flash the terminal when an application rings the bell.",
                    "bell.toggle",
                    s.bell_behavior == BellBehavior::Visual,
                    window,
                    cx,
                );
                let history_description = format!(
                    "Keep up to {} lines per new terminal. Set a custom limit in settings.json.",
                    s.scrollback_lines,
                );
                rows.row(
                    "Scrollback history",
                    &history_description,
                    choices(
                        "scrollback.set",
                        &s.scrollback_lines.to_string(),
                        &[
                            ("0", "Off"),
                            ("1000", "1,000"),
                            ("10000", "10,000"),
                            ("100000", "100,000"),
                        ],
                    ),
                );
                rows.row(
                    "Ambiguous character width",
                    "Choose how many cells East Asian ambiguous characters occupy in new terminals.",
                    choices("width.set", &s.ambiguous_width.to_string(), &[("1", "1 cell"), ("2", "2 cells")]),
                );
            }
            Category::Profiles => self.profile_settings_rows(rows, cx),
            Category::Keyboard => self.keyboard_settings_rows(rows, cx),
            Category::Advanced => {
                rows.toggle(
                    "Debug logging",
                    "Write diagnostic events to the local log.",
                    "debug_logging.toggle",
                    s.debug_logging,
                    window,
                    cx,
                );
                rows.toggle(
                    "Crash reports",
                    "Save crash reports in the local state directory.",
                    "crash_reports.toggle",
                    s.crash_reports_enabled,
                    window,
                    cx,
                );
                rows.toggle(
                    "Performance tracing",
                    "Record slow workspace updates in the debug log.",
                    "performance_tracing.toggle",
                    s.performance_tracing_enabled,
                    window,
                    cx,
                );
                rows.row(
                    "Log rotation",
                    "Maximum size and number of diagnostic log files.",
                    Label::new(format!(
                        "{} bytes per file  ·  {} files",
                        s.diagnostic_log_max_bytes, s.diagnostic_log_files
                    )),
                );
                rows.row(
                    "Settings file",
                    "Copy the path to your settings.json configuration.",
                    Button::new("Copy Path")
                        .secondary()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| match settings_path() {
                            Ok(path) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    path.display().to_string(),
                                ));
                                this.settings_feedback("Copied settings path".into(), cx);
                            }
                            Err(error) => this.settings_feedback(error.to_string(), cx),
                        })),
                );
            }
        }
    }

    fn profile_settings_rows(&self, rows: &mut SettingsRows<'_>, cx: &mut Context<Self>) {
        rows.row(
            "Manage SSH profiles",
            "Add a connection or open your OpenSSH configuration file.",
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(action_button("Add profile", "profile.add", ""))
                .child(action_button("Open SSH config", "ssh.open_config", "")),
        );
        for profile in &self.ssh_profiles {
            let destination = profile.destination();
            if !matches_query(rows.query, rows.category, &profile.label, &destination) {
                continue;
            }
            let id = &profile.id;
            let index = self.settings.ssh_profiles.iter().position(|p| p.id == *id);
            let expanded = self.settings_view.profile_options.as_ref() == Some(id);
            let summary =
                div()
                    .debug_selector({
                        let id = id.clone();
                        move || format!("settings-profile-summary-{id}")
                    })
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(
                        match &profile.icon {
                            Some(icon) => format!("{icon} {}", profile.label),
                            None => profile.label.clone(),
                        },
                    ))
                    .child(Label::new(destination).muted(true));
            let mut actions = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(if index.is_some() && !profile.use_ssh_config {
                    action_button("Edit", "profile.edit", id)
                } else {
                    action_button("Open SSH config", "ssh.open_config", id)
                })
                .child(action_button("Duplicate", "profile.duplicate", id));
            if let Some(index) = index {
                let target = id.clone();
                actions = actions.child(
                    Button::new(if expanded { "Fewer options" } else { "Options" })
                        .id(format!("profile-options-{id}"))
                        .ghost()
                        .size(ComponentSize::Small)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings_view.profile_options =
                                (!expanded).then(|| target.clone());
                            cx.notify();
                        })),
                );
                if expanded {
                    actions = actions
                        .child(
                            action_button("↑", "profile.move_up", id)
                                .accessible_label("Move up")
                                .disabled(index == 0)
                                .tooltip("Move up"),
                        )
                        .child(
                            action_button("↓", "profile.move_down", id)
                                .accessible_label("Move down")
                                .disabled(index + 1 == self.settings.ssh_profiles.len())
                                .tooltip("Move down"),
                        )
                        .child(action_button("Style", "profile.cycle_style", id))
                        .child(action_button("Notify", "profile.notifications", id))
                        .child(action_button("Reconnect", "profile.reconnect", id))
                        .child(action_button("Keepalive", "profile.keepalive", id))
                        .child(action_button("Startup", "profile.startup", id))
                        .child(action_button("Delete", "profile.delete", id));
                }
            }
            let row = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .py_3()
                .border_b_1()
                .border_color(rows.theme.border())
                .child(summary)
                .child(actions);
            let row = row.when_some(index.filter(|_| expanded), |row, index| {
                let policy = match profile.reconnect_policy {
                    ReconnectPolicy::Never => "never",
                    ReconnectPolicy::OnFailure => "on failure",
                    ReconnectPolicy::Always => "always",
                };
                let details = format!(
                    "Position {} of {} · Notifications {} · Reconnect {} · Keepalive {} s · Connect at startup {}",
                    index + 1,
                    self.settings.ssh_profiles.len(),
                    on_off(profile.notifications),
                    policy,
                    profile.keepalive_seconds,
                    on_off(profile.connect_on_startup),
                );
                row.child(Label::new(details).muted(true))
            });
            rows.items.push(row.into_any_element());
        }
    }

    fn keyboard_settings_rows(&self, rows: &mut SettingsRows<'_>, cx: &mut Context<Self>) {
        for command in WorkspaceCommand::ALL {
            let binding = self
                .settings
                .display_binding_for(command)
                .unwrap_or_else(|| "Unbound".into());
            if !matches_query(
                rows.query,
                rows.category,
                command.title(),
                &format!("{} {binding}", command.id()),
            ) {
                continue;
            }
            let mut row = div()
                .w_full()
                .min_w_0()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .border_b_1()
                .border_color(rows.theme.border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(command.title()))
                        .child(
                            Button::new(binding)
                                .id(format!("edit-key-{}", command.id()))
                                .accessible_label(format!("Edit shortcut for {}", command.title()))
                                .secondary()
                                .size(ComponentSize::Small)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let initial = this
                                        .settings
                                        .binding_for(command)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let input = cx.new(|cx| {
                                        TextInput::new("settings-binding", cx)
                                            .accessible_label("Key binding")
                                            .full_width(true)
                                            .value(initial)
                                    });
                                    let focus = input.read(cx).focus_handle(cx);
                                    this.settings_view.binding_editor = Some((command, input));
                                    window
                                        .on_next_frame(move |window, cx| window.focus(&focus, cx));
                                    cx.notify();
                                })),
                        ),
                );
            if let Some((editing, input)) = &self.settings_view.binding_editor
                && command == *editing
            {
                let save = Button::new("Save")
                    .id("save-settings-binding")
                    .primary()
                    .size(ComponentSize::Small)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.save_settings_binding(command, cx)),
                    );
                let cancel = Button::new("Cancel")
                    .id("cancel-settings-binding")
                    .ghost()
                    .size(ComponentSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_view.binding_editor = None;
                        cx.notify();
                    }));
                let hint = "Enter a key such as secondary-c or a chord such as ctrl-k ctrl-c. Leave blank to unbind.";
                row = row
                    .child(Label::new(hint).muted(true))
                    .child(input.clone())
                    .child(div().flex().gap_2().child(save).child(cancel));
            }
            rows.items.push(row.into_any_element());
        }
    }

    fn save_settings_binding(&mut self, command: WorkspaceCommand, cx: &mut Context<Self>) {
        let Some((_, input)) = &self.settings_view.binding_editor else {
            return;
        };
        let binding = input.read(cx).current_value().trim().to_owned();
        let mut settings = self.settings.clone();
        settings.set_binding(command, binding);
        match settings_path().and_then(|path| settings.write(&path)) {
            Ok(()) => {
                self.settings = settings;
                apply_workspace_key_bindings(&self.settings, cx);
                self.refresh_application_menus(cx);
                self.settings_view.binding_editor = None;
                self.settings_feedback(format!("Updated shortcut for {}", command.title()), cx);
            }
            Err(error) => self.settings_feedback(format!("Could not save shortcut: {error}"), cx),
        }
    }

    pub(super) fn settings_feedback(&mut self, message: String, cx: &mut Context<Self>) {
        self.status = message.into();
        self.settings_view.feedback = Some(self.status.clone());
        cx.notify();
    }

    pub(super) fn export_settings(&mut self, cx: &mut Context<Self>) {
        let json = match self.settings.export_json() {
            Ok(json) => json,
            Err(error) => {
                self.settings_feedback(format!("Settings export failed: {error}"), cx);
                return;
            }
        };
        let directory = platform_home_directory().unwrap_or_else(|| PathBuf::from("."));
        let picker = cx.prompt_for_new_path(&directory, Some("muxt-settings.json"));
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<Option<PathBuf>> = async {
                let Some(path) = picker.await?? else {
                    return Ok(None);
                };
                cx.background_spawn(async move {
                    // A shareable export omits local configuration. Keep the live file intact.
                    if let Ok(live) = settings_path()
                        && let Ok(live) = live.canonicalize()
                        && path.canonicalize().ok().as_ref() == Some(&live)
                    {
                        anyhow::bail!("choose a destination other than the active settings file");
                    }
                    let parent = path
                        .parent()
                        .ok_or_else(|| anyhow::anyhow!("missing destination folder"))?;
                    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
                    temp.write_all(json.as_bytes())?;
                    temp.as_file().sync_all()?;
                    temp.persist(&path)?;
                    Ok(Some(path))
                })
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(path)) => {
                    this.settings_feedback(format!("Exported settings to {}", path.display()), cx)
                }
                Ok(None) => {}
                Err(error) => {
                    this.settings_feedback(format!("Settings export failed: {error}"), cx)
                }
            });
        })
        .detach();
    }

    pub(super) fn import_settings(&mut self, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Settings".into()),
        });
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<Option<PendingConfirmation>> = async {
                let Some(path) = picker.await??.and_then(|paths| paths.into_iter().next()) else {
                    return Ok(None);
                };
                cx.background_spawn(async move {
                    let bytes = storage::read_bounded(&path)?;
                    let settings = AppSettings::import_json(std::str::from_utf8(&bytes)?)?;
                    Ok(Some(PendingConfirmation::ImportSettings {
                        file: path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        settings: Box::new(settings),
                    }))
                })
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(confirmation)) => {
                    this.pending_confirmation = Some(confirmation);
                    cx.notify();
                }
                Ok(None) => {}
                Err(error) => {
                    this.settings_feedback(format!("Settings import failed: {error}"), cx)
                }
            });
        })
        .detach();
    }

    pub(super) fn install_imported_settings(
        &mut self,
        settings: AppSettings,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        settings.adopt_source(&self.settings);
        settings.write(path)?;
        let crash_reports_changed =
            self.settings.crash_reports_enabled != settings.crash_reports_enabled;
        self.terminal_font_size = settings.terminal_font_size;
        self.navigator_visible = settings.navigator_visible;
        self.navigator_width = settings.navigator_width;
        self.ssh_profiles = settings.merged_ssh_profiles();
        self.settings = settings;
        cx.set_global(configured_theme(self.settings.theme));
        apply_workspace_key_bindings(&self.settings, cx);
        self.refresh_application_menus(cx);
        self.reconfigure_diagnostic_logger();
        self.settings_error = None;
        self.settings_view.reset_results();
        self.mark_structure_changed();
        let message = if crash_reports_changed
            && let Err(error) = configure_crash_reports(self.settings.crash_reports_enabled)
        {
            format!("Imported settings. Could not apply crash reporting: {error}")
        } else {
            "Imported settings. Shell and history changes apply to new terminals.".into()
        };
        self.settings_feedback(message, cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn open_settings<'a>(
        cx: &'a mut TestAppContext,
        directory: &Path,
    ) -> (Entity<TerminalWorkspace>, &'a mut VisualTestContext) {
        cx.update(guic::init);
        let (workspace, cx) = cx.add_window_view(|_, cx| {
            TerminalWorkspace::new(
                AppSettings {
                    default_profile: "missing-test-shell".into(),
                    ..Default::default()
                },
                None,
                directory.join("workspace.json"),
                cx,
            )
        });
        workspace.update(cx, |this, cx| {
            this.info_dialog = Some(InfoDialog::Settings);
            cx.notify();
        });
        cx.simulate_resize(size(px(980.), px(740.)));
        (workspace, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
    }

    #[gpui::test]
    fn profile_order_and_editor_return_to_the_opening_screen(cx: &mut TestAppContext) {
        // Button clicks persist to the active settings file. Isolate that file from other tests.
        const FIXTURE: &str = "MUXT_PROFILE_NAVIGATION_TEST_DIR";
        let Some(directory) = std::env::var_os(FIXTURE) else {
            let directory = tempfile::tempdir().expect("test state directory");
            let result = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "settings_ui::tests::profile_order_and_editor_return_to_the_opening_screen",
                ])
                .env(FIXTURE, directory.path())
                .env("MUXT_STATE_DIR", directory.path())
                .output()
                .expect("run isolated profile test");
            assert!(
                result.status.success(),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        };
        let directory = PathBuf::from(directory);
        assert_eq!(
            settings_path().expect("isolated settings path"),
            directory.join("settings.json")
        );
        let (workspace, cx) = open_settings(cx, &directory);
        let mut first = quick_connect_profile("alpha.example").expect("first profile");
        first.id = "first".into();
        let mut second = quick_connect_profile("zulu.example").expect("second profile");
        second.id = "second".into();
        workspace.update(cx, |this, cx| {
            this.settings.ssh_profiles = vec![first, second];
            this.settings.recent_remote_profiles = vec!["second".into()];
            this.ssh_profiles = this.settings.merged_ssh_profiles();
            cx.notify();
        });
        click(cx, "settings-nav-SSH Profiles");
        click(cx, "guic-button-profile-options-first");
        cx.update(|window, _| window.enable_a11y_for_testing());
        for (selector, label) in [
            ("guic-button-settings-profile.move_up-first-↑", "Move up"),
            (
                "guic-button-settings-profile.move_down-first-↓",
                "Move down",
            ),
        ] {
            let button = cx.debug_bounds(selector).expect("reorder button");
            cx.simulate_mouse_move(button.center(), None, Modifiers::none());
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            let json = cx.update(|window, _| window.debug_a11y_tree_json().expect("settings tree"));
            let tree: serde_json::Value = serde_json::from_str(&json).expect("accessibility JSON");
            assert!(tree["nodes"].as_object().expect("nodes").values().any(|node|
                node["aria"]["role"] == "Tooltip" && node["aria"]["label"] == label
            ), "missing tooltip for {label}");
        }
        let first_above_second = |cx: &mut VisualTestContext| {
            cx.debug_bounds("settings-profile-summary-first")
                .expect("first row")
                .top()
                < cx.debug_bounds("settings-profile-summary-second")
                    .expect("second row")
                    .top()
        };
        assert!(first_above_second(cx));
        click(cx, "guic-button-settings-profile.move_down-first-↓");
        assert!(!first_above_second(cx));
        let stored =
            AppSettings::load_or_create(&directory.join("settings.json")).expect("saved order");
        assert_eq!(stored.merged_ssh_profiles()[0].id, "second");
        click(cx, "guic-button-settings-profile.move_up-first-↑");
        assert!(first_above_second(cx));

        click(cx, "guic-text-input-settings-search");
        cx.simulate_input("alpha.example");
        for close in ["Cancel", "Save", "escape"] {
            click(cx, "guic-button-settings-profile.edit-first-Edit");
            assert!(
                cx.debug_bounds("guic-text-input-remote-profile-name")
                    .is_some()
            );
            assert!(cx.debug_bounds("settings-card").is_some());
            if close == "escape" {
                cx.simulate_keystrokes("escape");
            } else {
                click(cx, &format!("guic-button-{close}"));
            }
            assert!(cx.debug_bounds("settings-profile-summary-first").is_some());
            assert!(cx.debug_bounds("settings-profile-summary-second").is_none());
            assert!(cx.debug_bounds("remote-profile-list").is_none());
        }
        click(cx, "settings-nav-SSH Profiles");
        click(cx, "guic-button-settings-profile.add--Add profile");
        click(cx, "guic-button-Cancel");
        assert!(cx.debug_bounds("settings-profile-summary-first").is_some());
        cx.simulate_keystrokes("escape");
        for command in [WorkspaceCommand::OpenSsh, WorkspaceCommand::OpenSftp] {
            cx.update(|window, cx| {
                workspace.update(cx, |this, cx| {
                    this.execute_command(command.id(), window, cx)
                })
            });
            for close in ["Save", "Cancel"] {
                click(cx, "guic-button-remote-profile-edit-first");
                assert!(cx.debug_bounds("remote-profile-list").is_some());
                click(cx, &format!("guic-button-{close}"));
                assert!(cx.debug_bounds("remote-profile-list").is_some());
            }
            cx.simulate_keystrokes("escape");
        }
        workspace.update(cx, |this, _| this.terminate_all_sessions());
    }

    #[gpui::test]
    fn settings_search_and_compact_navigation(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("fixture directory");
        let (workspace, cx) = open_settings(cx, root.path());
        click(cx, "settings-nav-Appearance");
        assert!(
            cx.debug_bounds("guic-button-settings-theme.set-light-Light")
                .is_some()
        );
        click(cx, "guic-text-input-settings-search");
        cx.simulate_input("cursor shape");
        assert!(
            cx.debug_bounds("guic-button-settings-cursor.set-bar-Bar")
                .is_some()
        );
        assert!(
            cx.debug_bounds("guic-button-settings-theme.set-light-Light")
                .is_none()
        );
        cx.simulate_input(" missing");
        click(cx, "guic-button-Clear search");
        assert!(
            cx.debug_bounds("guic-button-settings-theme.set-light-Light")
                .is_some()
        );
        cx.simulate_resize(size(px(420.), px(600.)));
        click(cx, "guic-select-trigger-settings-category");
        click(cx, "guic-select-item-2");
        assert!(
            cx.debug_bounds("guic-button-settings-cursor.set-bar-Bar")
                .is_some()
        );
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("settings-card").is_none());
        workspace.update(cx, |this, _| this.terminate_all_sessions());
    }

    #[gpui::test]
    fn settings_file_pickers_validate_and_confirm_before_replacing(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("fixture directory");
        let (workspace, cx) = open_settings(cx, root.path());
        workspace.update(cx, |this, _| {
            this.settings
                .shell_environment
                .insert("LOCAL_ONLY".into(), "private".into());
        });
        let export = root.path().join("shared.json");
        click(cx, "guic-button-settings-export");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| Some(export.clone()));
        cx.run_until_parked();
        let json = std::fs::read_to_string(&export).expect("exported JSON");
        assert!(!json.contains("LOCAL_ONLY"));

        click(cx, "guic-button-settings-import");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            None
        });
        cx.run_until_parked();
        let invalid = root.path().join("invalid.json");
        std::fs::write(&invalid, r#"{"scrollback_lines":-1}"#).expect("write invalid settings");
        click(cx, "guic-button-settings-import");
        cx.simulate_path_prompt_response(|_| Some(vec![invalid]));
        cx.run_until_parked();
        workspace.update(cx, |this, _| {
            assert!(this.status.contains("Settings import failed"));
            assert!(this.pending_confirmation.is_none());
            assert!(this.settings.shell_environment.contains_key("LOCAL_ONLY"));
        });
        click(cx, "guic-button-settings-import");
        cx.simulate_path_prompt_response(|_| Some(vec![export]));
        cx.run_until_parked();
        workspace.update(cx, |this, cx| {
            let Some(PendingConfirmation::ImportSettings { file, settings }) =
                this.pending_confirmation.take()
            else {
                panic!("expected confirmation");
            };
            assert_eq!(file, "shared.json");
            assert!(this.settings.shell_environment.contains_key("LOCAL_ONLY"));
            let live = root.path().join("settings.json");
            this.install_imported_settings(*settings, &live, cx)
                .expect("install confirmed settings");
            assert!(this.settings.shell_environment.is_empty());
            assert!(
                AppSettings::load_or_create(&live)
                    .expect("reload imported settings")
                    .shell_environment
                    .is_empty()
            );
            this.terminate_all_sessions();
        });
    }
}
