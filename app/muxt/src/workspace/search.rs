//! Search indexing, navigation, and the search bar.
use super::preferences::on_off;
use super::*;

impl TerminalWorkspace {
    pub(super) fn search_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.selected_text() else {
            self.status = SharedString::from("Nothing selected");
            cx.notify();
            return;
        };
        let query = query.chars().take(4096).collect::<String>();
        self.update_search_query(&query, cx);
        self.search_deadline = None;
        self.search_input = Self::create_search_input(query, cx);
        self.refresh_search_matches(cx);
        self.reveal_current_search_match(cx);
        self.show_search(window, cx);
    }

    pub(super) fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_menu = None;
        self.search_open = true;
        self.invalidate_search_for_changed_pane(cx);
        cx.notify();
        cx.on_next_frame(window, |this, window, cx| {
            if this.search_open {
                let focus = this.search_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
        });
    }

    pub(super) fn update_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_cancel.store(true, Ordering::Release);
        self.search_pending = false;
        self.search_navigation = None;
        self.search_pane_id = self.active_pane_id.clone();
        self.search_query = query.to_string();
        self.search_index = 0;
        self.search_matches.clear();
        self.search_error = None;
        self.search_cache = SearchCacheState::default();
        self.search_deadline = Some(Instant::now() + Duration::from_millis(150));
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_deadline = None;
        }
        cx.notify();
    }

    pub(super) fn refresh_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_cancel.store(true, Ordering::Release);
        self.search_cancel = Arc::new(AtomicBool::new(false));
        let cancelled = self.search_cancel.clone();
        self.search_pending = false;
        let Some((pane_id, model)) = self
            .active_pane()
            .map(|pane| (pane.id.clone(), pane.model.borrow().clone()))
        else {
            self.search_matches.clear();
            self.search_cache = SearchCacheState::default();
            return;
        };
        self.search_pending = true;
        self.search_deadline = None;
        self.search_pane_id = pane_id.clone();
        let query = self.search_query.clone();
        let options = self.search_options;
        let cache = SearchCacheState {
            pane_id: pane_id.clone(),
            query: query.clone(),
            indexed_rows: model.history_len(),
            history_origin: model.history_origin(),
            reset_sequence: model.search_reset_sequence(),
            options,
        };
        let task = cx.background_executor().spawn(async move {
            let result = model.search_cancellable(&query, options.into(), 0, &cancelled);
            (result, cancelled, cache)
        });
        cx.spawn(async move |this, cx| {
            let (result, cancelled, cache) = task.await;
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.active_pane_id != cache.pane_id
                    || this.search_query != cache.query
                    || this.search_options != cache.options
                {
                    return;
                }
                // A resize can reflow every row while the worker is searching.
                // Keep pending navigation, but never select stale coordinates.
                if this.active_pane().is_some_and(|pane| {
                    pane.model.borrow().search_reset_sequence() != cache.reset_sequence
                }) {
                    this.refresh_search_matches(cx);
                    return;
                }
                this.search_pending = false;
                match result {
                    Ok(matches) => {
                        this.search_matches = matches;
                        this.search_error = None;
                    }
                    Err(error) => {
                        this.search_matches.clear();
                        this.search_error =
                            Some(SharedString::from(format!("Invalid pattern: {error}")));
                    }
                }
                this.search_cache = cache;
                if this.search_index >= this.search_matches.len() {
                    this.search_index = 0;
                }
                let navigation = std::mem::take(&mut this.search_navigation);
                if !this.search_matches.is_empty() {
                    if let Some(offset) = navigation {
                        this.search_index =
                            offset.rem_euclid(this.search_matches.len() as isize) as usize;
                    }
                    if this.search_open {
                        this.reveal_current_search_match(cx);
                    }
                }
                // Output may have arrived while the snapshot was being searched.
                if this.active_pane().is_some_and(|pane| {
                    let model = pane.model.borrow();
                    model.history_len() != this.search_cache.indexed_rows
                        || model.history_origin() != this.search_cache.history_origin
                }) {
                    this.search_deadline = Some(Instant::now() + Duration::from_millis(150));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn navigate_command_output(&mut self, direction: i8, cx: &mut Context<Self>) {
        let Some(model) = self.active_pane().map(|pane| pane.model.clone()) else {
            return;
        };
        let count = model.borrow().command_outputs().len();
        if count == 0 {
            self.status = SharedString::from(
                "No command boundaries are available; enable OSC 133 shell integration",
            );
            cx.notify();
            return;
        }
        let index = if direction < 0 {
            self.command_navigation_index
                .unwrap_or(count)
                .saturating_sub(1)
        } else {
            self.command_navigation_index
                .map_or(0, |index| index.saturating_add(1).min(count - 1))
        };
        self.command_navigation_index = Some(index);
        if model.borrow_mut().reveal_command_output(index) {
            self.status = SharedString::from(format!("Command output {} / {count}", index + 1));
        }
        cx.notify();
    }

    pub(super) fn refresh_search_matches_incrementally(&mut self, cx: &mut Context<Self>) {
        let Some((pane_id, model)) = self
            .active_pane()
            .map(|pane| (pane.id.clone(), pane.model.clone()))
        else {
            self.refresh_search_matches(cx);
            return;
        };
        let model = model.borrow();
        let can_increment = !self.search_options.selection_only
            && !self.search_options.command_output_only
            && self.search_cache.pane_id == pane_id
            && self.search_cache.query == self.search_query
            && self.search_cache.options == self.search_options
            && self.search_cache.reset_sequence == model.search_reset_sequence()
            && model.history_origin() >= self.search_cache.history_origin;
        if !can_increment {
            drop(model);
            self.refresh_search_matches(cx);
            return;
        }
        let evicted = usize::try_from(
            model
                .history_origin()
                .saturating_sub(self.search_cache.history_origin),
        )
        .unwrap_or(usize::MAX);
        let stable_end = self.search_cache.indexed_rows.saturating_sub(model.rows());
        let rescan_start = stable_end.saturating_sub(evicted);
        let tail_matches = match model.search_from_with_options(
            &self.search_query,
            self.search_options.into(),
            rescan_start,
        ) {
            Ok(matches) => matches,
            Err(error) => {
                self.search_matches.clear();
                self.search_error = Some(SharedString::from(format!("Invalid pattern: {error}")));
                return;
            }
        };
        self.search_error = None;
        self.search_matches = self
            .search_matches
            .iter()
            .filter(|search_match| search_match.row >= evicted && search_match.row < stable_end)
            .map(|search_match| TerminalSearchMatch {
                row: search_match.row - evicted,
                start_column: search_match.start_column,
                end_column: search_match.end_column,
            })
            .chain(tail_matches)
            .take(MAX_WORKSPACE_SEARCH_MATCHES)
            .collect();
        self.search_cache.indexed_rows = model.history_len();
        self.search_cache.history_origin = model.history_origin();
        if self.search_index >= self.search_matches.len() {
            self.search_index = 0;
        }
    }

    pub(super) fn move_search(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !self.search_open {
            return;
        }
        self.invalidate_search_for_changed_pane(cx);
        if self.search_deadline.take().is_some() {
            self.refresh_search_matches_incrementally(cx);
        }
        if self.search_pending {
            // The first forward request selects the first new result; later
            // requests move relative to it, including changes in direction.
            self.search_navigation = Some(self.search_navigation.map_or_else(
                || if direction >= 0 { 0 } else { -1 },
                |offset| offset.saturating_add(direction.signum()),
            ));
            cx.notify();
            return;
        }
        let count = self.search_matches.len();
        if count == 0 {
            cx.notify();
            return;
        }
        if direction >= 0 {
            self.search_index = (self.search_index + 1) % count;
        } else {
            self.search_index = (self.search_index + count - 1) % count;
        }
        self.reveal_current_search_match(cx);
    }

    pub(super) fn reveal_current_search_match(&mut self, cx: &mut Context<Self>) {
        if !self.search_open || self.search_pending {
            return;
        }
        let Some(search_match) = self.search_matches.get(self.search_index).copied() else {
            return;
        };
        // Selection-only matches are already in view. Selecting a match would
        // narrow the search scope on the next edit.
        if !self.search_options.selection_only
            && let Some(pane) = self.active_pane()
        {
            pane.model.borrow_mut().reveal_search_match(search_match);
        }
        cx.notify();
    }

    pub(super) fn invalidate_search_for_changed_pane(&mut self, cx: &mut Context<Self>) {
        if self.search_open && self.search_pane_id != self.active_pane_id {
            let query = self.search_query.clone();
            self.update_search_query(&query, cx);
        }
    }

    pub(super) fn render_search(
        &self,
        window: &Window,
        trigger: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = guic::tokens::Theme::global(cx);
        let pending = self.search_pending || self.search_deadline.is_some();
        let result = if self.search_query.is_empty() {
            "Enter a search term".to_string()
        } else if pending {
            "Searching…".to_string()
        } else if let Some(error) = &self.search_error {
            // Regex diagnostics can include the entire query and a multi-line caret diagram.
            format!(
                "Invalid pattern · {}",
                error
                    .lines()
                    .last()
                    .unwrap_or_default()
                    .trim_start_matches("error: ")
            )
        } else if self.search_matches.is_empty() {
            "No matches".to_string()
        } else {
            format!("{} / {}", self.search_index + 1, self.search_matches.len())
        };
        let can_navigate = pending || !self.search_matches.is_empty();
        let navigation = |id, glyph, label, hint, direction| {
            Button::new(glyph)
                .id(id)
                .accessible_label(label)
                .ghost()
                .size(ComponentSize::Small)
                .disabled(!can_navigate)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.move_search(direction, cx);
                    this.show_search(window, cx);
                }))
                .tooltip(hint)
                .id(format!("{id}-hint"))
        };
        let mut filters = div().flex().flex_wrap().items_center().gap_1();
        let options = self.search_options;
        for (command, text, label, enabled) in [
            (
                WorkspaceCommand::ToggleSearchCaseSensitive,
                "Aa",
                "Match case",
                options.case_sensitive,
            ),
            (
                WorkspaceCommand::ToggleSearchWholeWord,
                "Word",
                "Match whole words",
                options.whole_word,
            ),
            (
                WorkspaceCommand::ToggleSearchRegex,
                ".*",
                "Use regular expressions",
                options.regex,
            ),
            (
                WorkspaceCommand::ToggleSearchSelectionOnly,
                "Selection",
                "Search selected text only",
                options.selection_only,
            ),
            (
                WorkspaceCommand::ToggleSearchCommandOutput,
                "Output",
                "Search command output only",
                options.command_output_only,
            ),
        ] {
            let button = Button::new(text)
                .id(command.id())
                .size(ComponentSize::Small);
            let button = if enabled {
                button.primary()
            } else {
                button.ghost()
            };
            filters = filters.child(
                button
                    .accessible_label(format!("{label}, {}", on_off(enabled)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute_command(command.id(), window, cx);
                        this.show_search(window, cx);
                    }))
                    .tooltip(label)
                    .id(format!("{}-hint", command.id())),
            );
        }
        let count = div()
            .id("terminal-search-result-count")
            .debug_selector(|| "terminal-search-result-count".into())
            .accessibility(AccessibilityProps::new(Role::Status).label(result.clone()))
            .flex_1()
            .min_w(px(110.0))
            .when(self.search_error.is_some() && !pending, |count| {
                count.flex_basis(relative(1.0))
            })
            .truncate()
            .text_right()
            .text_color(if self.search_error.is_some() && !pending {
                theme.danger()
            } else {
                theme.muted_foreground()
            })
            .child(result);
        div()
            .text_size(px(theme.typography.text_sm))
            .id("terminal-search-surface")
            .occlude()
            .on_mouse_down_out(cx.listener(
                move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if trigger
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return;
                    }
                    this.search_open = false;
                    // Restore focus during capture so the clicked control can take it next.
                    this.focus_active_terminal_if_unobstructed(window, cx);
                    cx.notify();
                },
            ))
            .debug_selector(|| "terminal-search-surface".to_string())
            .w((window.viewport_size().width - px(16.0)).min(px(520.0)))
            .p_2()
            .rounded(px(theme.radius.md))
            .border_1()
            .border_color(theme.border())
            .bg(theme.background())
            .shadow_md()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                let key = &event.keystroke;
                                if key.key == "enter"
                                    && (key.modifiers == gpui::Modifiers::none()
                                        || key.modifiers == gpui::Modifiers::shift())
                                    && !this.search_input.read(cx).is_composing()
                                {
                                    this.move_search(if key.modifiers.shift { -1 } else { 1 }, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(self.search_input.clone()),
                    )
                    .child(navigation(
                        "terminal-search-previous",
                        "↑",
                        "Previous match",
                        "Previous match (Shift+Enter)",
                        -1,
                    ))
                    .child(navigation(
                        "terminal-search-next",
                        "↓",
                        "Next match",
                        "Next match (Enter)",
                        1,
                    ))
                    .child(
                        Button::new("×")
                            .id("terminal-search-close")
                            .accessible_label("Close search")
                            .ghost()
                            .size(ComponentSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.search_open = false;
                                this.focus_active_terminal_next_frame(window, cx);
                                cx.notify();
                            }))
                            .tooltip("Close search (Esc)"),
                    ),
            )
            .child(filters.child(count))
            .into_any_element()
    }
}

pub(super) fn visible_search_matches(
    model: &TerminalModel,
    matches: &[TerminalSearchMatch],
    active: usize,
) -> (Vec<TerminalSearchMatch>, Option<usize>) {
    let end = model
        .history_len()
        .saturating_sub(model.viewport_offset().min(model.scrollback().len()));
    let start = end.saturating_sub(model.rows());
    let first = matches.partition_point(|search_match| search_match.row < start);
    let after_last = matches.partition_point(|search_match| search_match.row < end);
    let active = (first..after_last)
        .contains(&active)
        .then(|| active - first);
    (matches[first..after_last].to_vec(), active)
}
