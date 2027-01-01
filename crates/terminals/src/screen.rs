//! A terminal's screen as the core sees it: parsed from the program's output
//! with `vt100` (see `docs/decisions/terminal-library.md`), plus the raw tail
//! that rebuilds it.

use std::collections::VecDeque;
use std::num::NonZeroU16;

use crate::status::Report;

/// Lines of history kept above the screen.
const SCROLLBACK: usize = 10_000;
/// Raw output kept, to save when the program ends and replay later.
const TAIL_BYTES: usize = 1 << 20;

/// What the parser reports besides the screen itself.
#[derive(Debug, Default)]
pub struct Hooks {
    pub title: String,
    /// The program asked for focus reports (`CSI ? 1004 h`), which `vt100`
    /// does not track itself.
    pub focus_reports: bool,
    /// Status reports (OSC 7501) not yet taken.
    pub reports: Vec<Report>,
}

impl vt100::Callbacks for Hooks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title).into_owned();
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        if let Some(report) = crate::status::from_osc(params) {
            self.reports.push(report);
        }
    }

    fn unhandled_csi(
        &mut self,
        _: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1 == Some(b'?') && params.iter().any(|p| *p == [1004]) {
            match c {
                'h' => self.focus_reports = true,
                'l' => self.focus_reports = false,
                _ => {}
            }
        }
    }
}

/// One terminal's parsed screen.
pub struct Screen {
    parser: vt100::Parser<Hooks>,
    tail: VecDeque<u8>,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen").finish_non_exhaustive()
    }
}

fn nonzero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

/// What `terminal.read` shows: text, without colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// Lines from history, oldest first, before the screen.
    pub history: Vec<String>,
    pub screen: Vec<String>,
    /// Row and column of the cursor on the screen, from zero.
    pub cursor: (u16, u16),
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Screen {
        Screen {
            parser: vt100::Parser::new_with_callbacks(
                nonzero(rows),
                nonzero(cols),
                SCROLLBACK,
                Hooks::default(),
            ),
            tail: VecDeque::new(),
        }
    }

    /// Feed program output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        self.tail.extend(bytes);
        let excess = self.tail.len().saturating_sub(TAIL_BYTES);
        self.tail.drain(..excess);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(nonzero(rows), nonzero(cols));
    }

    pub fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (cols.get(), rows.get())
    }

    pub fn title(&self) -> &str {
        &self.parser.callbacks().title
    }

    /// Status reports seen since the last call, oldest first.
    pub fn take_reports(&mut self) -> Vec<Report> {
        std::mem::take(&mut self.parser.callbacks_mut().reports)
    }

    pub fn focus_reports(&self) -> bool {
        self.parser.callbacks().focus_reports
    }

    pub fn tail(&self) -> Vec<u8> {
        let (a, b) = self.tail.as_slices();
        [a, b].concat()
    }

    /// The screen and up to `history` lines above it, as text.
    pub fn text(&mut self, history: usize) -> Text {
        let (cols, rows) = self.size();
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let kept = screen.scrollback();
        let mut lines = Vec::new();
        let mut offset = history.min(kept);
        while offset > 0 {
            screen.set_scrollback(offset);
            let take = offset.min(usize::from(rows));
            lines.extend(screen.rows(0, cols).take(take).map(trim));
            offset -= take;
        }
        screen.set_scrollback(0);
        Text {
            history: lines,
            screen: screen.rows(0, cols).map(trim).collect(),
            cursor: screen.cursor_position(),
        }
    }

    /// Every line kept, oldest first, as text. A line the terminal's width
    /// broke is whole again.
    pub fn unwrapped(&mut self) -> String {
        let (cols, rows) = self.size();
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let mut offset = screen.scrollback();
        let mut out = String::new();
        loop {
            screen.set_scrollback(offset);
            let take = match offset {
                0 => usize::from(rows),
                above => above.min(usize::from(rows)),
            };
            for (n, line) in (0..rows).zip(screen.rows(0, cols)).take(take) {
                if screen.row_wrapped(n) {
                    out.push_str(&line);
                } else {
                    out.push_str(line.trim_end());
                    out.push('\n');
                }
            }
            if offset == 0 {
                out.truncate(out.trim_end().len());
                return out;
            }
            offset -= take;
        }
    }

    /// Bytes that redraw this screen in a viewer's terminal from any state:
    /// clear, then contents, cursor and input modes.
    pub fn paint(&self) -> Vec<u8> {
        let mut out = b"\x1b[0m\x1b[H\x1b[2J".to_vec();
        out.extend(self.parser.screen().state_formatted().into_bytes());
        out
    }
}

fn trim(mut line: String) -> String {
    line.truncate(line.trim_end().len());
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_has_the_screen_and_the_history_above_it() {
        let mut screen = Screen::new(20, 3);
        for n in 1..=6 {
            screen.feed(format!("line {n}\r\n").as_bytes());
        }
        let text = screen.text(10);
        assert_eq!(text.history, ["line 1", "line 2", "line 3", "line 4"]);
        assert_eq!(text.screen, ["line 5", "line 6", ""]);
        assert_eq!(text.cursor, (2, 0));
        assert_eq!(screen.text(1).history, ["line 4"]);
    }

    #[test]
    fn unwrapped_text_is_every_line_kept_whole_and_plain() {
        let mut screen = Screen::new(10, 3);
        let long = "https://me:tok@host/a/b/c";
        screen.feed(format!("first\r\n\x1b[31m{long}\x1b[0m\r\n").as_bytes());
        for n in 1..=7 {
            screen.feed(format!("line {n}\r\n").as_bytes());
        }
        assert_eq!(
            screen.unwrapped(),
            format!("first\n{long}\nline 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7")
        );
        assert_eq!(Screen::new(10, 3).unwrapped(), "");
    }

    #[test]
    fn a_paint_rebuilds_the_same_screen_elsewhere() {
        let mut screen = Screen::new(20, 4);
        screen.feed(b"\x1b[31mred\x1b[0m\r\nplain\x1b]0;my title\x07");
        let mut copy = Screen::new(20, 4);
        copy.feed(b"garbage that the paint clears");
        copy.feed(&screen.paint());
        assert_eq!(copy.text(0).screen, screen.text(0).screen);
        assert_eq!(screen.title(), "my title");
    }
}
