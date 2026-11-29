use muxt_terminal::{TerminalColor, TerminalModel, TerminalPosition};

#[test]
fn height_resize_preserves_output_and_the_live_prompt() {
    let mut model = TerminalModel::new(16, 4);
    model.write("one\r\ntwo\r\nthree\r\nprompt> ");
    model.resize(16, 2);
    assert_eq!(model.lines()[0].text(), "three");
    assert_eq!(model.lines()[1].text(), "prompt>");
    assert_eq!(model.cursor(), TerminalPosition { row: 1, column: 8 });
    assert_eq!(
        model
            .scrollback()
            .iter()
            .map(|line| line.text())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    model.resize(16, 4);
    assert_eq!(model.lines()[3].text(), "prompt>");
    assert_eq!(model.cursor(), TerminalPosition { row: 3, column: 8 });
    assert!(model.scrollback().is_empty());
}

#[test]
fn height_resize_discards_unused_rows_before_scrolling_and_bounds_history() {
    let mut model = TerminalModel::new(16, 4).max_scrollback(1);
    model.write("prompt> ");
    model.resize(16, 2);
    assert_eq!(model.lines()[0].text(), "prompt>");
    assert!(model.scrollback().is_empty());
    model.resize(16, 4);
    model.write("\r\ntwo\r\nthree\r\nfour");
    model.resize(16, 1);
    assert_eq!(model.lines()[0].text(), "four");
    assert_eq!(model.scrollback().len(), 1);
    assert_eq!(model.scrollback()[0].text(), "three");
    assert_eq!(model.history_origin(), 2);
}

#[test]
fn resize_preserves_cleared_and_custom_tab_stops() {
    let mut model = TerminalModel::new(24, 4);
    model.write("\x1b[3g\x1b[1;6H\x1bH\r");
    model.resize(24, 2);
    model.write("\t");
    assert_eq!(model.cursor().column, 5);
    model.write("\t");
    assert_eq!(model.cursor().column, 23);
    model.resize(40, 2);
    model.write("\r\t\t");
    assert_eq!(model.cursor().column, 24);
}

#[test]
fn height_resize_in_an_alternate_screen_preserves_main_screen_output() {
    let mut model = TerminalModel::new(16, 4);
    model.write("one\r\ntwo\r\nthree\r\nprompt> \x1b[?1049hTUI");
    model.resize(16, 2);
    assert_eq!(model.lines()[0].text(), "TUI");
    model.write("\x1b[?1049l");
    assert_eq!(model.lines()[0].text(), "three");
    assert_eq!(model.lines()[1].text(), "prompt>");
    assert_eq!(model.cursor(), TerminalPosition { row: 1, column: 8 });
    assert_eq!(model.scrollback()[0].text(), "one");
    assert_eq!(model.scrollback()[1].text(), "two");
}

#[test]
fn deleting_all_lines_clears_the_region_without_panicking() {
    for rows in [1, 2, 4] {
        for count in [rows, rows + 1, 65_535] {
            let mut model = TerminalModel::new(8, rows);
            model.write("occupied\x1b[H\x1b[44m");
            model.write(&format!("\x1b[{count}M"));
            assert!(model.lines().iter().all(|line| line.text().is_empty()));
            assert!(
                model
                    .lines()
                    .iter()
                    .flat_map(|line| line.cells())
                    .all(|cell| { cell.style.background == Some(TerminalColor::Blue) })
            );
            assert_eq!(model.cursor(), TerminalPosition { row: 0, column: 0 });
        }
    }
}

#[test]
fn deleting_lines_preserves_rows_outside_the_scroll_region() {
    let mut model = TerminalModel::new(8, 4);
    model.write("one\r\ntwo\r\nthree\r\nfour\x1b[1;3r\x1b[H\x1b[99M");
    let lines: Vec<_> = model.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines, ["", "", "", "four"]);
}

#[test]
fn erase_display_preserves_cursor_and_scroll_region() {
    let mut model = TerminalModel::new(8, 4);
    model.write("one\r\ntwo\r\nthree\r\nfour\x1b[2;3r\x1b[3;4H\x1b[2J");
    assert_eq!(model.cursor(), TerminalPosition { row: 2, column: 3 });
    assert!(model.lines().iter().all(|line| line.text().is_empty()));
    model.write("x\r\ny");
    assert_eq!(model.lines()[1].text(), "   x");
    assert_eq!(model.lines()[2].text(), "y");
    assert_eq!(model.lines()[3].text(), "");
}

#[test]
fn erase_saved_lines_preserves_the_visible_screen() {
    let mut model = TerminalModel::new(8, 2);
    model.write("history\r\none\r\ntwo");
    assert!(!model.scrollback().is_empty());
    let cursor = model.cursor();
    model.write("\x1b[3J");
    assert!(model.scrollback().is_empty());
    assert_eq!(model.lines()[0].text(), "one");
    assert_eq!(model.lines()[1].text(), "two");
    assert_eq!(model.cursor(), cursor);
}

#[test]
fn horizontal_positioning_does_not_reapply_the_vertical_origin() {
    let mut model = TerminalModel::new(8, 6);
    model.write("\x1b[3;6r\x1b[?6h\x1b[2;3H\x1b[5G");
    assert_eq!(model.cursor(), TerminalPosition { row: 3, column: 4 });
}

#[test]
fn oversized_scroll_counts_do_not_fill_history_with_blank_lines() {
    let mut model = TerminalModel::new(8, 3);
    model.write("one\r\ntwo\r\nthree\x1b[65535S");
    assert_eq!(model.scrollback().len(), 3);
    assert!(model.lines().iter().all(|line| line.text().is_empty()));
    for direction in ['S', 'T'] {
        model.write("\x1b[r\x1b[Hone\r\ntwo\r\nthree\x1b[2;3r");
        model.write(&format!("\x1b[65535{direction}"));
        let lines: Vec<_> = model.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["one", "", ""]);
    }
}

#[test]
fn cursor_reports_use_the_active_origin() {
    let mut model = TerminalModel::new(8, 6);
    model.write("\x1b[3;6r\x1b[?6h\x1b[2;4H\x1b[6n\x1b[?6n");
    assert_eq!(model.take_response_bytes(), b"\x1b[2;4R\x1b[?2;4R");
    model.write("\x1b[?6l\x1b[4;4H\x1b[6n");
    assert_eq!(model.take_response_bytes(), b"\x1b[4;4R");
}

#[test]
fn unsupported_and_overflowed_sequences_do_not_invoke_unrelated_commands() {
    let mut model = TerminalModel::new(8, 3);
    model.write("kept");
    let cursor = model.cursor();
    for sequence in ["\x1b[>2J", "\x1b[?2S", "\x1b(#D"] {
        model.write(sequence);
        assert_eq!(model.cursor(), cursor);
        assert_eq!(model.lines()[0].text(), "kept");
    }
    let overflow = format!("\x1b[{}J", "2;".repeat(64));
    model.write(&overflow);
    assert_eq!(model.cursor(), cursor);
    assert_eq!(model.lines()[0].text(), "kept");
}

#[test]
fn relative_vertical_motion_stops_at_margins_without_origin_mode() {
    let mut model = TerminalModel::new(8, 6);
    model.write("\x1b[2;5r");
    for (command, row, column) in [
        ('A', 1, 2),
        ('F', 1, 0),
        ('B', 4, 2),
        ('E', 4, 0),
        ('e', 4, 2),
    ] {
        model.write(&format!("\x1b[3;3H\x1b[65535{command}"));
        assert_eq!(model.cursor(), TerminalPosition { row, column });
    }
    model.write("\x1b[1;3H\x1b[99A");
    assert_eq!(model.cursor(), TerminalPosition { row: 0, column: 2 });
    model.write("\x1b[6;3H\x1b[99B");
    assert_eq!(model.cursor(), TerminalPosition { row: 5, column: 2 });
}

#[test]
fn scroll_margin_defaults_and_invalid_ranges_preserve_state() {
    let mut model = TerminalModel::new(8, 6);
    model.write("\x1b[2;5r\x1b[3;3H\x1b[5;2r");
    assert_eq!(model.cursor(), TerminalPosition { row: 2, column: 2 });
    model.write("\x1b[?6h\x1b[99;1H");
    assert_eq!(model.cursor(), TerminalPosition { row: 4, column: 0 });
    model.write("\x1b[2;0r");
    assert_eq!(model.cursor(), TerminalPosition { row: 1, column: 0 });
    model.write("\x1b[99;1H");
    assert_eq!(model.cursor(), TerminalPosition { row: 5, column: 0 });
}
