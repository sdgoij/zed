//! Winter's engine behind Zed's [`Content`].
//!
//! `terminal_view` paints [`Content`], so the backend's job is to project
//! Winter's screen into it: rows of cells with alacritty-compatible colours and
//! flags, the cursor, the modes and the scroll facts. Keeping the projection
//! here means the rest of the terminal sees no Winter type at all
//! (DESIGN-winter.md, Appendix E.6).
#![allow(
    dead_code,
    reason = "the terminal adopts this backend in a follow-up commit"
)]

use alacritty_terminal::term::cell::{Cell as AlacrittyCell, Flags};
use gpui::Keystroke;
use unicode_width::UnicodeWidthChar;

use winter::embed::Engine;
use winter::grid::{RowSnapshot, Screen};
use winter::term_connection::Connection;
use winter::view::{SelectionKind, SelectionSide};
use winter::{CursorType, TextAttribute, TextColor, UnderlineStyle};

use crate::terminal_settings::{AlternateScroll, CursorShape as SettingsCursorShape};
use crate::{
    Cell, Color, Content, Cursor, CursorShape, GridLinesChange, IndexedCell, Modes, NamedColor,
    Point, Range, Rgb, SelectionRange, TerminalBounds,
};

/// Winter's engine, viewed as Zed's terminal state.
pub(crate) struct WinterBackend {
    engine: Engine,
}

impl WinterBackend {
    pub(crate) fn new(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Self {
        Self {
            engine: Engine::new(connection, columns, rows),
        }
    }

    pub(crate) fn size(&self) -> (i32, i32) {
        self.engine.size()
    }

    pub(crate) fn pump(&mut self) -> bool {
        self.engine.pump()
    }

    pub(crate) fn resize(&mut self, columns: i32, rows: i32) {
        self.engine.resize(columns, rows);
    }

    pub(crate) fn shrink_to_used(&mut self) {
        self.engine.shrink_to_used();
    }

    /// Sends bytes to the program.
    ///
    /// Zed encodes its keys and mouse reports itself (`mappings`), so the
    /// backend takes what that produced rather than re-encoding a toolkit event.
    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) {
        self.engine.write_bytes(bytes);
    }

    /// Feeds program output straight into the emulator, for a host that read it
    /// itself or injected it.
    pub(crate) fn write_output(&mut self, bytes: &[u8]) {
        self.engine.write_output(bytes);
    }

    pub(crate) fn key(&mut self, event: &::winter::input::Event) {
        self.engine.key(event);
    }

    pub(crate) fn mouse(&mut self, event: &::winter::input::MouseEvent) -> bool {
        self.engine.mouse(event)
    }

    pub(crate) fn paste(&mut self, text: &str) -> String {
        self.engine.paste(text)
    }

    /// Drops the history and lifts the cursor's line to the top.
    pub(crate) fn clear_saved_screen(&mut self) {
        self.engine.clear_saved_screen();
    }

    /// Replaces the selection, in document coordinates.
    pub(crate) fn set_selection(&mut self, selection: Option<::winter::Selection>) {
        self.engine.set_selection(selection);
    }

    /// Selects the bracket pair or word under a screen cell.
    pub(crate) fn select_word_at(&mut self, cell: (i32, i32)) {
        self.engine.select_word_at(cell);
    }

    /// The OSC 8 hyperlink or scheme URL under a screen cell.
    pub(crate) fn link_at(&mut self, cell: (i32, i32)) -> Option<::winter::links::Link> {
        self.engine.link_at(cell)
    }

    /// The link under a screen cell, with the host resolving text links.
    pub(crate) fn link_at_with<F>(
        &mut self,
        cell: (i32, i32),
        find: F,
    ) -> Option<(String, bool, i32, i32, i32, i32)>
    where
        F: FnMut(&str, usize) -> Option<(usize, usize, String, bool)>,
    {
        let link = self.engine.link_at_with(cell, find)?;
        Some((
            link.url,
            link.is_url,
            link.start_row,
            link.start_column,
            link.end_row,
            link.end_column,
        ))
    }

    pub(crate) fn toggle_vi_mode(&mut self) {
        self.engine.toggle_vi_mode();
    }

    pub(crate) fn vi_goto_point(&mut self, cell: (i32, i32)) {
        self.engine.vi_goto_point(cell);
    }

    pub(crate) fn vi_motion(&mut self, motion: ::winter::vi::ViMotion) {
        self.engine.vi_motion(motion);
    }

    pub(crate) fn vi_start_selection(&mut self, kind: ::winter::view::SelectionKind) {
        self.engine.vi_start_selection(kind);
    }

    pub(crate) fn vi_extend_selection(&mut self) -> Option<(i32, i32)> {
        self.engine.vi_extend_selection()
    }

    pub(crate) fn vi_scroll(&mut self, lines: i32) {
        self.engine.vi_scroll(lines);
    }

    pub(crate) fn vi_scroll_to_top(&mut self) {
        self.engine.vi_scroll_to_top();
    }

    pub(crate) fn vi_scroll_to_bottom(&mut self) {
        self.engine.vi_scroll_to_bottom();
    }

    pub(crate) fn set_simple_selection(
        &mut self,
        anchor: (i32, i32),
        anchor_side: SelectionSide,
        end: (i32, i32),
        end_side: SelectionSide,
    ) {
        self.engine
            .set_simple_selection(anchor, anchor_side, end, end_side);
    }

    pub(crate) fn select_kind(
        &mut self,
        kind: SelectionKind,
        cell: (i32, i32),
        side: SelectionSide,
    ) {
        self.engine.select_kind(kind, cell, side);
    }

    pub(crate) fn drag_selection(&mut self, cell: (i32, i32), side: SelectionSide) {
        self.engine.drag_selection(cell, side);
    }

    /// The text of the current selection.
    pub(crate) fn selection_text(&mut self) -> Option<String> {
        self.engine.selection_text()
    }

    /// A handle that searches the document off the engine's thread.
    pub(crate) fn search_handle(&mut self) -> ::winter::term_control::SearchHandle {
        self.engine.search_handle()
    }

    /// Sets the cells that end a word for semantic selection.
    pub(crate) fn set_semantic_escape_chars(&mut self, chars: &str) {
        self.engine.set_semantic_escape_chars(chars);
    }

    /// Drops the events Winter raises; the alacritty term still drives the UI.
    pub(crate) fn discard_events(&mut self) {
        self.engine.take_events(std::time::Instant::now());
    }

    /// Takes the events Winter raised since the last call.
    pub(crate) fn take_events(&mut self) -> Vec<::winter::term_events::TerminalEvent> {
        self.engine.take_events(std::time::Instant::now())
    }

    /// Tells the program whether the pane has focus (DECSET 1004).
    pub(crate) fn focus(&mut self, focused: bool) -> Option<String> {
        self.engine.focus(focused)
    }

    pub(crate) fn set_alternate_scroll(&mut self, alternate: AlternateScroll) {
        self.engine
            .set_alternate_scroll(matches!(alternate, AlternateScroll::On));
    }

    pub(crate) fn set_default_cursor_style(&mut self, shape: SettingsCursorShape) {
        self.engine.set_default_cursor_style(cursor_type(shape));
    }

    pub(crate) fn scroll(&self) -> i32 {
        self.engine.scroll()
    }

    pub(crate) fn max_scroll(&mut self) -> i32 {
        self.engine.max_scroll()
    }

    pub(crate) fn scroll_to(&mut self, scroll: i32) {
        self.engine.scroll_to(scroll);
    }

    pub(crate) fn scroll_to_top(&mut self) {
        self.engine.scroll_to_top();
    }

    pub(crate) fn scroll_to_bottom(&mut self) {
        self.engine.scroll_to_bottom();
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.engine.title()
    }

    pub(crate) fn working_directory(&self) -> Option<&str> {
        self.engine.working_directory()
    }

    /// How many rows the live screen has.
    pub(crate) fn screen_lines(&self) -> usize {
        self.engine.size().1.max(0) as usize
    }

    /// How many rows the document holds, history included.
    pub(crate) fn total_lines(&mut self) -> usize {
        self.screen_lines()
            .saturating_add(self.engine.max_scroll().max(0) as usize)
    }

    /// Every document row's text, top to bottom.
    pub(crate) fn content_text(&mut self) -> String {
        let height = self.total_lines() as i32;
        self.engine.history_text(height, height.max(0) as usize)
    }

    /// The last `count` non-empty lines, oldest first.
    pub(crate) fn last_non_empty_lines(&mut self, count: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let mut row = self.total_lines() as i32 - 1;
        while row >= 0 && lines.len() < count {
            let text = self.engine.row_text(row);
            let line = text.trim_end();
            if !line.is_empty() {
                lines.push(line.to_owned());
            }
            row -= 1;
        }
        lines.reverse();
        lines
    }

    /// The document row of the program's cursor, history included.
    ///
    /// This is what `history_size + cursor_line` meant to alacritty: the live
    /// screen starts at `document_height - height`, so a screen row plus that
    /// base is the cursor's absolute row.
    pub(crate) fn cursor_document_row(&mut self) -> i32 {
        let screen = self.engine.snapshot();
        screen.top + screen.cursor.1
    }

    /// Whether the cursor is blinking, from the engine's cursor style.
    pub(crate) fn cursor_blinking(&mut self) -> bool {
        self.engine.snapshot().cursor_blinking
    }

    /// Projects the visible screen into the shape `terminal_view` paints.
    pub(crate) fn content(&mut self, bounds: TerminalBounds, last: &Content) -> Content {
        let screen = self.engine.snapshot();
        // Cells carry grid lines, as alacritty's do: the live screen is 0 and
        // history is negative, so a selection from either side compares.
        let base = screen.document_height - screen.height;
        let selection = self.engine.selection().map(|selection| {
            let (mut start, mut end) = (
                Point {
                    line: selection.anchor.1 - base,
                    column: selection.anchor.0.max(0) as usize,
                },
                Point {
                    line: selection.end.1 - base,
                    column: selection.end.0.max(0) as usize,
                },
            );
            if end < start {
                std::mem::swap(&mut start, &mut end);
            }
            SelectionRange {
                start,
                end,
                is_block: selection.block,
            }
        });

        let display_offset = (screen.document_height - screen.height - screen.top).max(0) as usize;
        let total_lines = screen.document_height as usize;
        // In vi mode the painted cursor is the vi cursor, and alacritty keeps it
        // visible while the view is scrolled, so the program cursor's facts no
        // longer apply. Winter addresses the vi cursor in document rows; map it
        // to the screen row this `Content` paints with.
        let vi_cursor = self.engine.vi_cursor();
        let (column, line) = match vi_cursor {
            Some((column, row)) => (column, row - screen.top),
            None => screen.cursor,
        };
        let cursor_visible = vi_cursor.is_some() || screen.cursor_visible;
        let cursor_shape = if cursor_visible {
            cursor_shape(screen.cursor_shape)
        } else {
            CursorShape::Hidden
        };
        let cursor_char = screen
            .rows
            .get(line.max(0) as usize)
            .and_then(|row| char_at(row, column))
            .unwrap_or(' ');
        let bottom_row_occupied = line as usize + 1 >= screen.rows.len()
            || screen.rows.last().is_some_and(|row| {
                row.runs
                    .iter()
                    .any(|run| run.text.chars().any(|character| character != ' '))
            });
        let history = (total_lines - screen.height as usize) as i32;

        // The viewport changed when the screen size changed, or when output
        // moved the rows by an amount the display offset did not follow. The
        // hovered word survives only an unchanged viewport, shifted by the
        // offset the way alacritty's projection did.
        let grid_size_changed =
            screen.width != last.columns as i32 || screen.height != last.screen_lines as i32;
        let total_lines_delta = total_lines as i64 - last.total_lines as i64;
        let display_offset_delta = display_offset as i64 - last.display_offset as i64;
        let grid_lines_change = if grid_size_changed || total_lines_delta != display_offset_delta {
            GridLinesChange::Changed
        } else {
            GridLinesChange::Unchanged
        };
        let last_hovered_word = match &last.last_hovered_word {
            Some(word) if grid_lines_change == GridLinesChange::Unchanged => {
                let mut word = word.clone();
                if total_lines_delta != 0 {
                    word.word_match = Range::new(
                        Point::new(
                            word.word_match.start().line - display_offset_delta as i32,
                            word.word_match.start().column,
                        ),
                        Point::new(
                            word.word_match.end().line - display_offset_delta as i32,
                            word.word_match.end().column,
                        ),
                    );
                }
                Some(word)
            }
            _ => None,
        };

        Content {
            cells: project_cells(&screen, display_offset as i32),
            mode: project_modes(&self.engine, &screen),
            total_lines,
            display_offset,
            columns: screen.width.max(0) as usize,
            screen_lines: screen.height.max(0) as usize,
            selection_text: Default::default(),
            selection,
            cursor: Cursor {
                shape: cursor_shape,
                point: Point {
                    line: line.max(0) - display_offset as i32,
                    column: column.max(0) as usize,
                },
            },
            cursor_char,
            terminal_bounds: bounds,
            last_hovered_word,
            grid_lines_change,
            scrolled_to_top: display_offset as i32 >= history,
            scrolled_to_bottom: display_offset == 0,
            bottom_row_occupied,
        }
    }
}

/// The Winter event for a GPUI keystroke, when Winter can spell it.
///
/// The caller routes a keystroke here only when `to_esc_str` already has a
/// sequence for it, so a printable key still takes the text-input path. No
/// codepoint is passed: every routed keystroke is a chord or a special key,
/// and a codepoint would make Ctrl+Alt look like an AltGr layer.
pub(crate) fn key_event(keystroke: &Keystroke) -> Option<::winter::input::Event> {
    let key = key_of(&keystroke.key)?;

    // Ctrl+Alt is an AltGr layer for a character key: the layout, not the
    // terminal, decides the character, so leave it to Zed's encoder.
    if matches!(
        key,
        ::winter::input::Key::Char(_) | ::winter::input::Key::Space
    ) && keystroke.modifiers.control
        && keystroke.modifiers.alt
    {
        return None;
    }

    // With Alt+Shift Zed appends the key's uppercased name, while Winter uses
    // the layout's shifted character; they agree for letters but not for
    // digits and punctuation, so leave those to Zed's encoder.
    if let ::winter::input::Key::Char(character) = key
        && keystroke.modifiers.alt
        && keystroke.modifiers.shift
        && !character.is_ascii_lowercase()
    {
        return None;
    }

    // Zed sends a line feed for Shift+Enter; Winter's legacy encoder sends a
    // carriage return. Leave it to `to_esc_str` until Winter matches.
    if key == ::winter::input::Key::Enter
        && keystroke.modifiers.shift
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.platform
    {
        return None;
    }

    Some(::winter::input::Event::Key {
        key,
        pressed: true,
        repeat: false,
        modifiers: ::winter::input::Modifiers {
            shift: keystroke.modifiers.shift,
            ctrl: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            command: keystroke.modifiers.platform,
        },
        virtual_key: 0,
        scan_code: 0,
        repeat_count: 1,
        codepoint: None,
    })
}

/// Maps GPUI's key name to Winter's key identity.
fn key_of(name: &str) -> Option<::winter::input::Key> {
    use ::winter::input::Key;

    Some(match name {
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "enter" => Key::Enter,
        "backspace" | "back" => Key::Backspace,
        "space" => Key::Space,
        "home" => Key::Home,
        "end" => Key::End,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "clear" => Key::Clear,
        name => {
            if let Some(number) = name
                .strip_prefix('f')
                .and_then(|rest| rest.parse::<u8>().ok())
            {
                if (1..=24).contains(&number) {
                    Key::Function(number)
                } else {
                    return None;
                }
            } else {
                let mut characters = name.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) => Key::Char(character),
                    _ => return None,
                }
            }
        }
    })
}

/// The Winter mouse event Zed's report describes.
///
/// The caller has already decided the event is reported (its mode checks), so
/// this only translates the button, the held set and the modifiers. Winter's
/// row is zero-based on the screen, which is the grid line Zed's report adds
/// one to.
pub(crate) fn mouse_event(
    point: Point,
    kind: crate::MouseKind,
    modifiers: gpui::Modifiers,
) -> Option<::winter::input::MouseEvent> {
    use ::winter::input::{MouseButton, MouseButtons, MouseEvent, WHEEL_DELTA, WheelAxis};

    let position = (point.column as i32, point.line);
    let mut buttons = MouseButtons::default();
    let mut event = match kind {
        crate::MouseKind::Press(button) => MouseEvent::press(position, mouse_button(button)?),
        crate::MouseKind::Release(button) => MouseEvent::release(position, mouse_button(button)?),
        crate::MouseKind::Move(button) => {
            if let Some(button) = button {
                match mouse_button(button)? {
                    MouseButton::Left => buttons.left = true,
                    MouseButton::Middle => buttons.middle = true,
                    MouseButton::Right => buttons.right = true,
                }
            }
            MouseEvent::moved(position)
        }
        crate::MouseKind::Wheel(lines) => {
            MouseEvent::wheel(position, WheelAxis::Vertical, WHEEL_DELTA * lines.signum())
        }
    };

    event.buttons = buttons;
    // The encoder reads the modifier sides through the `alt()`/`ctrl()`
    // helpers, so setting the left side is enough for a collapsed toolkit
    // state.
    event.modifiers.shift = modifiers.shift;
    event.modifiers.left_ctrl = modifiers.control;
    event.modifiers.left_alt = modifiers.alt;
    Some(event)
}

/// Maps a toolkit button to Winter's; the navigation buttons have no report.
fn mouse_button(button: gpui::MouseButton) -> Option<::winter::input::MouseButton> {
    use ::winter::input::MouseButton;

    Some(match button {
        gpui::MouseButton::Left => MouseButton::Left,
        gpui::MouseButton::Middle => MouseButton::Middle,
        gpui::MouseButton::Right => MouseButton::Right,
        gpui::MouseButton::Navigate(_) => return None,
    })
}

/// Builds Zed's cells from the runs of one screen, in grid coordinates.
fn project_cells(screen: &Screen, offset: i32) -> Vec<IndexedCell> {
    let capacity = (screen.width.max(0) * screen.height.max(0)) as usize;
    let mut cells: Vec<(Point, AlacrittyCell)> = Vec::with_capacity(capacity);

    for (line, row) in screen.rows.iter().enumerate() {
        for run in &row.runs {
            let mut column = run.column;
            for character in run.text.chars() {
                // A combining mark belongs to the cell before it, which is how
                // the buffer holds it (DESIGN-winter.md, Appendix E.9).
                let width = UnicodeWidthChar::width(character).unwrap_or(1);
                if width == 0 {
                    if let Some((_, last)) = cells.last_mut() {
                        last.push_zerowidth(character);
                    }
                    continue;
                }

                let mut cell = compatible_cell(&run.attribute, character);
                if width == 2 {
                    cell.flags.insert(Flags::WIDE_CHAR);
                }
                cells.push((
                    Point {
                        line: line as i32 - offset,
                        column: column.max(0) as usize,
                    },
                    cell,
                ));

                if width == 2 {
                    let mut spacer = compatible_cell(&run.attribute, ' ');
                    spacer.flags.insert(Flags::WIDE_CHAR_SPACER);
                    cells.push((
                        Point {
                            line: line as i32 - offset,
                            column: (column + 1).max(0) as usize,
                        },
                        spacer,
                    ));
                }
                column += width as i32;
            }
        }
    }

    cells
        .into_iter()
        .map(|(point, cell)| IndexedCell {
            point,
            cell: Cell::from_alacritty(cell),
        })
        .collect()
}

/// One cell with `attribute`'s colours and flags.
fn compatible_cell(attribute: &TextAttribute, character: char) -> AlacrittyCell {
    let mut cell = AlacrittyCell::default();
    cell.c = character;
    cell.fg = color(attribute.get_foreground(), false);
    cell.bg = color(attribute.get_background(), true);
    cell.flags = flags(attribute);
    cell
}

fn color(text: TextColor, background: bool) -> Color {
    if text.is_default() {
        Color::Named(if background {
            NamedColor::Background
        } else {
            NamedColor::Foreground
        })
    } else if text.is_rgb() {
        Color::Spec(Rgb {
            r: text.get_r(),
            g: text.get_g(),
            b: text.get_b(),
        })
    } else {
        // The engine reports ANSI colours by index; alacritty reports the named
        // colour so the theme keeps ownership of the palette.
        match text.get_index() {
            0 => Color::Named(NamedColor::Black),
            1 => Color::Named(NamedColor::Red),
            2 => Color::Named(NamedColor::Green),
            3 => Color::Named(NamedColor::Yellow),
            4 => Color::Named(NamedColor::Blue),
            5 => Color::Named(NamedColor::Magenta),
            6 => Color::Named(NamedColor::Cyan),
            7 => Color::Named(NamedColor::White),
            8 => Color::Named(NamedColor::BrightBlack),
            9 => Color::Named(NamedColor::BrightRed),
            10 => Color::Named(NamedColor::BrightGreen),
            11 => Color::Named(NamedColor::BrightYellow),
            12 => Color::Named(NamedColor::BrightBlue),
            13 => Color::Named(NamedColor::BrightMagenta),
            14 => Color::Named(NamedColor::BrightCyan),
            15 => Color::Named(NamedColor::BrightWhite),
            index => Color::Indexed(index),
        }
    }
}

fn flags(attribute: &TextAttribute) -> Flags {
    let mut flags = Flags::empty();
    if attribute.is_bold(true) {
        flags.insert(Flags::BOLD);
    }
    if attribute.is_faint() {
        flags.insert(Flags::DIM);
    }
    if attribute.is_italic() {
        flags.insert(Flags::ITALIC);
    }
    if attribute.is_invisible() {
        flags.insert(Flags::HIDDEN);
    }
    if attribute.is_crossed_out() {
        flags.insert(Flags::STRIKEOUT);
    }
    if attribute.is_reverse_video() {
        flags.insert(Flags::INVERSE);
    }
    match attribute.get_underline_style() {
        UnderlineStyle::NoUnderline => {}
        UnderlineStyle::SinglyUnderlined => flags.insert(Flags::UNDERLINE),
        UnderlineStyle::DoublyUnderlined => flags.insert(Flags::DOUBLE_UNDERLINE),
        UnderlineStyle::CurlyUnderlined => flags.insert(Flags::UNDERCURL),
        UnderlineStyle::DottedUnderlined => flags.insert(Flags::DOTTED_UNDERLINE),
        UnderlineStyle::DashedUnderlined => flags.insert(Flags::DASHED_UNDERLINE),
    };
    flags
}

fn project_modes(engine: &Engine, screen: &Screen) -> Modes {
    let input = engine.input_modes();
    let mut modes = Modes::NONE;

    if input.cursor_key {
        modes.insert(Modes::APP_CURSOR);
    }
    if input.keypad {
        modes.insert(Modes::APP_KEYPAD);
    }
    if screen.cursor_visible {
        modes.insert(Modes::SHOW_CURSOR);
    }
    if input.line_feed {
        modes.insert(Modes::LINE_FEED_NEW_LINE);
    }
    if input.line_wrap {
        modes.insert(Modes::LINE_WRAP);
    }
    if input.origin {
        modes.insert(Modes::ORIGIN);
    }
    if input.insert {
        modes.insert(Modes::INSERT);
    }
    if input.focus_event {
        modes.insert(Modes::FOCUS_IN_OUT);
    }
    if input.alternate_scroll {
        modes.insert(Modes::ALTERNATE_SCROLL);
    }
    if input.in_alternate_buffer {
        modes.insert(Modes::ALT_SCREEN);
    }
    if input.sgr_mouse {
        modes.insert(Modes::SGR_MOUSE);
    }
    if input.utf8_mouse {
        modes.insert(Modes::UTF8_MOUSE);
    }
    if input.default_mouse {
        modes.insert(Modes::MOUSE_REPORT_CLICK);
    }
    if input.button_event_mouse {
        modes.insert(Modes::MOUSE_DRAG);
    }
    if input.any_event_mouse {
        modes.insert(Modes::MOUSE_MOTION);
    }
    if engine.bracketed_paste() {
        modes.insert(Modes::BRACKETED_PASTE);
    }
    modes
}

fn char_at(row: &RowSnapshot, column: i32) -> Option<char> {
    for run in &row.runs {
        let mut at = run.column;
        for character in run.text.chars() {
            let width = UnicodeWidthChar::width(character).unwrap_or(1);
            if width == 0 {
                continue;
            }
            if at <= column && column < at + width as i32 {
                return Some(character);
            }
            at += width as i32;
        }
    }
    None
}

fn cursor_type(shape: SettingsCursorShape) -> CursorType {
    match shape {
        SettingsCursorShape::Block => CursorType::FullBox,
        SettingsCursorShape::Underline => CursorType::Underscore,
        SettingsCursorShape::Bar => CursorType::VerticalBar,
        SettingsCursorShape::Hollow => CursorType::EmptyBox,
    }
}

fn cursor_shape(shape: CursorType) -> CursorShape {
    match shape {
        CursorType::Legacy | CursorType::FullBox => CursorShape::Block,
        CursorType::EmptyBox => CursorShape::HollowBlock,
        CursorType::Underscore | CursorType::DoubleUnderscore => CursorShape::Underline,
        CursorType::VerticalBar => CursorShape::Bar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Keystroke, px};
    use winter::term_connection::Queue;

    fn bounds() -> TerminalBounds {
        TerminalBounds::new(px(16.), px(8.), Bounds::default())
    }

    fn backend(columns: i32, rows: i32) -> (WinterBackend, Queue) {
        let queue = Queue::default();
        let backend = WinterBackend::new(Box::new(queue.clone()), columns, rows);
        (backend, queue)
    }

    #[test]
    fn fed_bytes_become_cells_and_a_cursor() {
        let (mut backend, queue) = backend(4, 2);
        queue.feed(b"hi");
        assert!(backend.pump());

        let content = backend.content(bounds(), &Content::default());

        assert_eq!(content.cells.len(), 8);
        assert_eq!(content.cells[0].point, Point { line: 0, column: 0 });
        assert_eq!(content.cells[0].cell.character(), 'h');
        assert_eq!(content.cells[1].cell.character(), 'i');
        assert_eq!(content.cursor.point, Point { line: 0, column: 2 });
        assert_eq!(content.cursor_char, ' ');
        assert_eq!((content.columns, content.screen_lines), (4, 2));
        assert_eq!(content.total_lines, 2);
        assert!(content.mode.contains(Modes::SHOW_CURSOR));
    }

    #[test]
    fn a_resize_changes_the_cell_grid() {
        let (mut backend, _queue) = backend(4, 2);

        backend.resize(8, 3);
        let content = backend.content(bounds(), &Content::default());

        assert_eq!((content.columns, content.screen_lines), (8, 3));
        assert_eq!(content.cells.len(), 24);
    }

    #[test]
    fn alternate_scroll_is_reported_in_the_modes() {
        let (mut backend, _queue) = backend(4, 2);
        assert!(
            backend
                .content(bounds(), &Content::default())
                .mode
                .contains(Modes::ALTERNATE_SCROLL)
        );

        backend.set_alternate_scroll(AlternateScroll::Off);
        assert!(
            !backend
                .content(bounds(), &Content::default())
                .mode
                .contains(Modes::ALTERNATE_SCROLL)
        );
    }

    #[test]
    fn colours_and_attributes_reach_the_cells() {
        let (mut backend, queue) = backend(4, 2);
        queue.feed(b"\x1b[1;31mx");
        backend.pump();

        let content = backend.content(bounds(), &Content::default());
        let cell = &content.cells[0];

        assert_eq!(cell.character(), 'x');
        assert!(cell.is_bold());
        assert_eq!(cell.foreground(), Color::Named(NamedColor::Red));
    }

    #[test]
    fn a_wide_character_keeps_its_spacer() {
        let (mut backend, queue) = backend(4, 1);
        queue.feed("漢".as_bytes());
        backend.pump();

        let content = backend.content(bounds(), &Content::default());

        assert_eq!(content.cells[0].character(), '漢');
        assert!(content.cells[1].is_wide_char_spacer());
        assert_eq!(content.cursor.point.column, 2);
    }

    #[test]
    fn a_hidden_cursor_is_reported_as_hidden() {
        let (mut backend, queue) = backend(4, 2);
        queue.feed(b"\x1b[?25l");
        backend.pump();

        let content = backend.content(bounds(), &Content::default());

        assert_eq!(content.cursor.shape, CursorShape::Hidden);
        assert!(!content.mode.contains(Modes::SHOW_CURSOR));
    }

    #[test]
    fn an_underline_style_reaches_the_cell() {
        let (mut backend, queue) = backend(4, 2);
        queue.feed(b"\x1b[4:3mx");
        backend.pump();

        let content = backend.content(bounds(), &Content::default());

        assert!(content.cells[0].has_undercurl());
    }

    #[test]
    fn wrap_origin_and_insert_are_reported_in_the_modes() {
        let (mut backend, queue) = backend(4, 2);
        let modes = backend.content(bounds(), &Content::default()).mode;
        assert!(modes.contains(Modes::LINE_WRAP));
        assert!(!modes.contains(Modes::ORIGIN));
        assert!(!modes.contains(Modes::INSERT));

        queue.feed(b"\x1b[?7l\x1b[?6h\x1b[4h");
        backend.pump();

        let modes = backend.content(bounds(), &Content::default()).mode;
        assert!(!modes.contains(Modes::LINE_WRAP));
        assert!(modes.contains(Modes::ORIGIN));
        assert!(modes.contains(Modes::INSERT));
    }

    #[test]
    fn vi_mode_paints_the_vi_cursor() {
        let (mut backend, queue) = backend(8, 2);
        queue.feed(b"abc");
        backend.pump();

        backend.toggle_vi_mode();
        backend.vi_goto_point((0, 0));
        backend.vi_motion(winter::vi::ViMotion::Right);

        let content = backend.content(bounds(), &Content::default());

        assert_eq!(content.cursor.point, Point { line: 0, column: 1 });
        assert_eq!(content.cursor_char, 'b');
        assert_ne!(content.cursor.shape, CursorShape::Hidden);
    }

    #[test]
    fn a_vi_selection_reaches_the_painted_content() {
        let (mut backend, queue) = backend(8, 2);
        queue.feed(b"abc");
        backend.pump();

        backend.toggle_vi_mode();
        backend.vi_goto_point((0, 0));
        backend.vi_start_selection(SelectionKind::Simple);
        backend.vi_motion(winter::vi::ViMotion::Right);
        backend.vi_motion(winter::vi::ViMotion::Right);
        assert_eq!(backend.vi_extend_selection(), Some((2, 0)));

        let content = backend.content(bounds(), &Content::default());
        let selection = content.selection.expect("a painted selection");

        assert_eq!(selection.start, Point { line: 0, column: 0 });
        assert_eq!(selection.end, Point { line: 0, column: 2 });
    }

    #[test]
    fn special_keys_encode_like_the_zed_encoder() {
        use crate::mappings::keys::to_esc_str;

        let keys = [
            "tab",
            "escape",
            "enter",
            "backspace",
            "space",
            "home",
            "end",
            "up",
            "down",
            "left",
            "right",
            "pageup",
            "pagedown",
            "insert",
            "delete",
            "a",
            "A",
            "z",
            "Z",
            "0",
            "@",
            "[",
            "\\",
            "]",
            "^",
            "_",
            "?",
            "f1",
            "f2",
            "f3",
            "f4",
            "f5",
            "f6",
            "f7",
            "f8",
            "f9",
            "f10",
            "f11",
            "f12",
            "f13",
            "f14",
            "f15",
            "f16",
            "f17",
            "f18",
            "f19",
            "f20",
        ];
        let modifiers = |control: bool, alt: bool, shift: bool| gpui::Modifiers {
            control,
            alt,
            shift,
            platform: false,
            function: false,
        };
        let modifier_sets = [
            ("", modifiers(false, false, false)),
            ("shift", modifiers(false, false, true)),
            ("ctrl", modifiers(true, false, false)),
            ("alt", modifiers(false, true, false)),
            ("shift-ctrl", modifiers(true, false, true)),
            ("shift-alt", modifiers(false, true, true)),
            ("ctrl-alt", modifiers(true, true, false)),
            ("shift-ctrl-alt", modifiers(true, true, true)),
        ];
        let modes = [
            ("", Modes::NONE),
            ("\x1b[?1h", Modes::APP_CURSOR),
            ("\x1b[?20h", Modes::LINE_FEED_NEW_LINE),
        ];

        let mut failures = Vec::new();

        for (setup, mode) in modes {
            for (prefix, modifiers) in modifier_sets {
                for key in keys {
                    let name = if prefix.is_empty() {
                        key.to_string()
                    } else {
                        format!("{prefix}-{key}")
                    };
                    let keystroke = Keystroke {
                        modifiers,
                        key: key.to_string(),
                        key_char: None,
                    };

                    // A printed key is delivered by the text-input path, so
                    // only the sequences Zed's encoder produces are compared.
                    for option_as_meta in [false, true] {
                        let Some(expected) = to_esc_str(&keystroke, mode, option_as_meta) else {
                            continue;
                        };
                        let Some(event) = key_event(&keystroke) else {
                            // The cases Zed keeps off the engine: its Shift+Enter
                            // line feed, AltGr (Ctrl+Alt on a character), and
                            // Alt+Shift on a non-letter, where the two encoders
                            // disagree on the shifted character.
                            let character = key.chars().next().filter(|_| key.chars().count() == 1);
                            let alt_gr = modifiers.control && modifiers.alt && character.is_some();
                            let layout_shift = modifiers.alt
                                && modifiers.shift
                                && character.is_some_and(|c| !c.is_ascii_lowercase());
                            if name != "shift-enter" && !alt_gr && !layout_shift {
                                failures.push(format!("{name}: no Winter event"));
                            }
                            continue;
                        };

                        let (mut backend, queue) = backend(20, 4);
                        if !setup.is_empty() {
                            queue.feed(setup.as_bytes());
                            backend.pump();
                        }
                        backend.key(&event);

                        let written = queue.take_written();
                        let actual = String::from_utf8_lossy(&written);
                        if actual != expected {
                            failures.push(format!(
                                "{name} with {setup:?}, option_as_meta={option_as_meta}: \
                                 expected {expected:?}, got {actual:?}",
                            ));
                        }
                    }
                }
            }
        }

        assert!(
            failures.is_empty(),
            "{} mismatches:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    fn check_mouse_case(
        failures: &mut Vec<String>,
        setup: &str,
        name: &str,
        point: Point,
        kind: crate::MouseKind,
        modifiers: gpui::Modifiers,
        expected: Option<Vec<u8>>,
    ) {
        let Some(event) = mouse_event(point, kind, modifiers) else {
            if expected.is_some() {
                failures.push(format!("{name} at {point:?}: no Winter event"));
            }
            return;
        };

        let (mut backend, queue) = backend(120, 60);
        if !setup.is_empty() {
            queue.feed(setup.as_bytes());
            backend.pump();
        }
        let repeats = match kind {
            crate::MouseKind::Wheel(lines) => lines.unsigned_abs(),
            _ => 1,
        };
        let mut sent = true;
        for _ in 0..repeats {
            sent &= backend.mouse(&event);
        }
        let written = queue.take_written();

        match expected {
            Some(expected) if !sent => {
                failures.push(format!(
                    "{name} at {point:?}: not sent, wanted {expected:?}"
                ));
            }
            Some(expected) if written != expected => {
                failures.push(format!(
                    "{name} at {point:?}: expected {expected:?}, got {written:?}"
                ));
            }
            None if sent => {
                failures.push(format!("{name} at {point:?}: sent {written:?}"));
            }
            _ => {}
        }
    }

    #[test]
    fn mouse_reports_match_the_zed_encoder() {
        use crate::mappings::mouse::{mouse_button_report, mouse_moved_report, scroll_report};
        use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, point};

        let modes = [
            ("\x1b[?1000h", Modes::MOUSE_REPORT_CLICK),
            ("\x1b[?1002h", Modes::MOUSE_DRAG),
            ("\x1b[?1003h", Modes::MOUSE_MOTION),
            (
                "\x1b[?1000h\x1b[?1006h",
                Modes::MOUSE_REPORT_CLICK | Modes::SGR_MOUSE,
            ),
            (
                "\x1b[?1002h\x1b[?1006h",
                Modes::MOUSE_DRAG | Modes::SGR_MOUSE,
            ),
            (
                "\x1b[?1003h\x1b[?1006h",
                Modes::MOUSE_MOTION | Modes::SGR_MOUSE,
            ),
            (
                "\x1b[?1000h\x1b[?1005h",
                Modes::MOUSE_REPORT_CLICK | Modes::UTF8_MOUSE,
            ),
            (
                "\x1b[?1003h\x1b[?1005h",
                Modes::MOUSE_MOTION | Modes::UTF8_MOUSE,
            ),
        ];
        let modifier_sets = [
            Modifiers::none(),
            Modifiers {
                shift: true,
                ..Default::default()
            },
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                shift: true,
                alt: true,
                control: true,
                ..Default::default()
            },
        ];
        let buttons = [MouseButton::Left, MouseButton::Middle, MouseButton::Right];

        let mut failures = Vec::new();

        for (setup, mode) in modes {
            let mut positions = vec![
                Point { line: 0, column: 0 },
                Point { line: 2, column: 3 },
                Point {
                    line: 4,
                    column: 10,
                },
            ];
            if mode.intersects(Modes::SGR_MOUSE | Modes::UTF8_MOUSE) {
                // The default encoding cannot carry a cell above 94.
                positions.push(Point {
                    line: 50,
                    column: 100,
                });
            }

            for &modifiers in &modifier_sets {
                for &point in &positions {
                    for button in buttons {
                        check_mouse_case(
                            &mut failures,
                            setup,
                            &format!("press {button:?}"),
                            point,
                            crate::MouseKind::Press(button),
                            modifiers,
                            mouse_button_report(point, button, modifiers, true, mode),
                        );
                        check_mouse_case(
                            &mut failures,
                            setup,
                            &format!("release {button:?}"),
                            point,
                            crate::MouseKind::Release(button),
                            modifiers,
                            mouse_button_report(point, button, modifiers, false, mode),
                        );
                        check_mouse_case(
                            &mut failures,
                            setup,
                            &format!("drag {button:?}"),
                            point,
                            crate::MouseKind::Move(Some(button)),
                            modifiers,
                            mouse_moved_report(point, Some(button), modifiers, mode),
                        );
                    }

                    check_mouse_case(
                        &mut failures,
                        setup,
                        "hover",
                        point,
                        crate::MouseKind::Move(None),
                        modifiers,
                        mouse_moved_report(point, None, modifiers, mode),
                    );
                }

                for lines in [1, -1, 3, -3] {
                    let event = ScrollEvent {
                        delta: ScrollDelta::Lines(point(0., lines as f32)),
                        modifiers,
                        ..Default::default()
                    };
                    let origin = Point { line: 0, column: 0 };
                    let expected = scroll_report(origin, lines, &event, mode)
                        .map(|reports| reports.flatten().collect::<Vec<u8>>());
                    check_mouse_case(
                        &mut failures,
                        setup,
                        &format!("wheel {lines}"),
                        origin,
                        crate::MouseKind::Wheel(lines),
                        modifiers,
                        expected,
                    );
                }
            }
        }

        assert!(
            failures.is_empty(),
            "{} mismatches:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn paste_is_filtered_and_framed_by_the_engine() {
        let (mut backend, queue) = backend(8, 2);
        queue.feed(b"\x1b[?2004h");
        backend.pump();

        let bytes = backend.paste("a\x1bb\nc");

        assert_eq!(bytes, "\x1b[200~ab\rc\x1b[201~");
        assert_eq!(String::from_utf8_lossy(&queue.take_written()), bytes);
    }

    #[test]
    fn focus_reports_once_for_a_program_that_asked() {
        let (mut backend, queue) = backend(8, 2);
        queue.feed(b"\x1b[?1004h");
        backend.pump();

        assert_eq!(backend.focus(true).as_deref(), Some("\x1b[I"));
        assert_eq!(backend.focus(true), None);
        assert_eq!(backend.focus(false).as_deref(), Some("\x1b[O"));
        assert_eq!(queue.take_written(), b"\x1b[I\x1b[O");
    }

    #[test]
    fn the_alternate_screen_turns_the_wheel_into_cursor_keys() {
        let (mut backend, queue) = backend(8, 2);
        queue.feed(b"\x1b[?1049h");
        backend.set_alternate_scroll(AlternateScroll::On);
        backend.pump();

        let origin = Point { line: 0, column: 0 };
        let wheel_up = mouse_event(origin, crate::MouseKind::Wheel(1), gpui::Modifiers::none())
            .expect("a wheel event");
        assert!(backend.mouse(&wheel_up));
        assert_eq!(queue.take_written(), b"\x1b[A");

        // Application-cursor mode selects the SS3 form.
        queue.feed(b"\x1b[?1h");
        backend.pump();
        let wheel_down = mouse_event(origin, crate::MouseKind::Wheel(-1), gpui::Modifiers::none())
            .expect("a wheel event");
        assert!(backend.mouse(&wheel_down));
        assert_eq!(queue.take_written(), b"\x1bOB");
    }

    #[test]
    fn written_bytes_reach_the_program() {
        let (mut backend, queue) = backend(4, 2);

        backend.write_bytes(b"ls\r");

        assert_eq!(String::from_utf8_lossy(&queue.written()), "ls\r");
    }
}
