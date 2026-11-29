// SPDX-License-Identifier: Apache-2.0
// Adapted from GUIC command_palette.rs (https://github.com/foctal/guic).
// See the repository's LICENSE file.
// Integration coverage for the upstream GUIC command palette.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{AppContext as _, Keystroke, SharedString, TestAppContext, VisualContext as _};

    use guic::prelude::{CommandPalette, CommandPaletteItem};

    #[gpui::test]
    fn arrow_keys_and_enter_activate_the_highlighted_command(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let activated = Rc::new(RefCell::new(Vec::<SharedString>::new()));
        let callback = activated.clone();
        let (palette, cx) = cx.add_window_view(|_, cx| {
            CommandPalette::new("commands", cx)
                .items(vec![
                    CommandPaletteItem::new("open", "Open"),
                    CommandPaletteItem::new("save", "Save"),
                ])
                .on_activate(move |item, _, _| {
                    callback.borrow_mut().push(item.id().clone());
                })
        });
        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            palette.update(cx, |palette, cx| {
                palette.focus_handle().focus(window, cx);
            });
        })
        .expect("window update should succeed");

        cx.dispatch_keystroke(window, Keystroke::parse("down").expect("keystroke parses"));
        cx.dispatch_keystroke(window, Keystroke::parse("enter").expect("keystroke parses"));

        assert_eq!(activated.borrow().as_slice(), ["save"]);
    }

    #[gpui::test]
    fn keyboard_navigation_scrolls_results_inside_a_small_window(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let (palette, cx) = cx.add_window_view(|_, cx| {
            CommandPalette::new("commands", cx)
                .items(
                    (0..24)
                        .map(|index| {
                            CommandPaletteItem::new(index.to_string(), format!("Command {index}"))
                        })
                        .collect(),
                )
                .max_results(24)
        });
        cx.simulate_resize(gpui::size(gpui::px(640.0), gpui::px(480.0)));
        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            palette.read(cx).focus_handle().focus(window, cx);
        })
        .expect("focus palette");
        for _ in 0..20 {
            cx.dispatch_keystroke(window, Keystroke::parse("down").expect("down"));
        }
        let selected = cx
            .debug_bounds("guic-command-palette-item-20")
            .expect("selected result");
        assert!(selected.top() >= gpui::px(0.0));
        assert!(selected.bottom() <= gpui::px(480.0));
    }

    #[gpui::test]
    fn native_editing_shortcuts_filter_the_upstream_palette(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let activated = Rc::new(RefCell::new(Vec::<SharedString>::new()));
        let callback = activated.clone();
        let (palette, cx) = cx.add_window_view(|_, cx| {
            CommandPalette::new("commands", cx)
                .items(vec![
                    CommandPaletteItem::new("open", "Open"),
                    CommandPaletteItem::new("save", "Save"),
                ])
                .on_activate(move |item, _, _| {
                    callback.borrow_mut().push(item.id().clone());
                })
        });
        cx.update(|window, cx| {
            palette.read(cx).focus_handle().focus(window, cx);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("Open".into()));
        });
        let window = cx.window_handle();
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        for key in ["v", "a"] {
            cx.dispatch_keystroke(
                window,
                Keystroke::parse(&format!("{modifier}-{key}")).expect("native editing shortcut"),
            );
            // GUIC reads the clipboard asynchronously and drains queued input on the next frame.
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("Save".into()));
        });
        cx.dispatch_keystroke(
            window,
            Keystroke::parse(&format!("{modifier}-v")).expect("native paste"),
        );
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.dispatch_keystroke(window, Keystroke::parse("enter").expect("submit"));
        assert_eq!(activated.borrow().as_slice(), ["save"]);
    }

    #[gpui::test]
    fn escape_requests_dismissal(cx: &mut TestAppContext) {
        cx.update(guic::init);
        let dismissed = Rc::new(RefCell::new(false));
        let callback = dismissed.clone();
        let (palette, cx) = cx.add_window_view(|_, cx| {
            CommandPalette::new("commands", cx).on_dismiss(move |_, _| {
                *callback.borrow_mut() = true;
            })
        });
        let window = cx.window_handle();
        cx.update_window(window, |_, window, cx| {
            palette.update(cx, |palette, cx| {
                palette.focus_handle().focus(window, cx);
            });
        })
        .expect("window update should succeed");

        cx.dispatch_keystroke(
            window,
            Keystroke::parse("escape").expect("keystroke parses"),
        );

        assert!(*dismissed.borrow());
    }
}
