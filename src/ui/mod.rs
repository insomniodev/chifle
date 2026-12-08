//! The interface as a state machine: a commit log and, one level in, the
//! diff of a commit. One of them fills the screen at a time.
//!
//! [`App::update`] takes a [`Msg`], changes the state and returns the
//! [`Effect`]s it wants carried out. It never reads git or the terminal
//! itself, so everything here runs in tests from constructed messages.

mod diff;
mod log;

use jiff::tz::TimeZone;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::git::{self, Batch, Diff, Head, Stat};
use crate::render::{self, Theme, clean, pad, truncate, width};

use diff::DiffState;
use log::LogState;

/// A key press, reduced to what chifle tells apart. Every action is on a
/// plain key; the two with Ctrl are shortcuts for something plain keys do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A character typed without Ctrl or Alt. The space bar is `Char(' ')`.
    Char(char),
    Enter,
    Esc,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    CtrlC,
    CtrlU,
}

/// A turn of the scroll wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wheel {
    Up,
    Down,
}

/// Everything that can happen to the interface: input from the terminal, and
/// the replies to the [`Request`]s it made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// The time, in seconds since the Unix epoch. The ages of commits and
    /// the dates the log is grouped by follow it.
    Now(i64),
    Resize {
        width: u16,
        height: u16,
    },
    Key(Key),
    Paste(String),
    Wheel(Wheel),
    /// A left click or a tap, on a row of the screen counted from zero.
    Click {
        row: u16,
    },
    Head(Result<Head, git::Error>),
    /// The number of files with uncommitted changes.
    Dirty(Result<usize, git::Error>),
    Log {
        generation: u64,
        batch: Batch,
    },
    /// How much the commits `hashes` changed, paired with their hashes. A
    /// commit that is missing from the answer changed nothing.
    Stats {
        hashes: Vec<String>,
        result: Result<Vec<(String, Stat)>, git::Error>,
    },
    Diff {
        request: u64,
        result: Result<Diff, git::Error>,
    },
}

/// What a diff is the diff of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A commit, by its hash.
    Commit(String),
    /// The uncommitted changes in the work tree.
    Worktree,
}

/// Something to read from git. Each is answered with one [`Msg`], and the
/// answers may arrive in any order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Start the log over, dropping any that is running, and read its first
    /// batch. Answered with [`Msg::Log`] under the same generation.
    StartLog {
        generation: u64,
    },
    /// Read the next batch of the log of this generation.
    NextLog {
        generation: u64,
    },
    Head,
    Dirty,
    /// Measure how much each of these commits changed. Answered with
    /// [`Msg::Stats`] carrying the same hashes.
    Stats {
        hashes: Vec<String>,
    },
    Diff {
        request: u64,
        target: Target,
        context: u32,
    },
}

/// What [`App::update`] wants done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Git(Request),
    /// Put text on the clipboard.
    Copy(String),
    Quit,
}

/// How an [`App`] draws.
#[derive(Debug, Clone)]
pub struct Options {
    pub theme: Theme,
    /// The time zone commit dates are shown in.
    pub tz: TimeZone,
    /// The time at the start, in seconds since the Unix epoch. [`Msg::Now`]
    /// moves it on.
    pub now: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Log,
    Diff,
}

/// A one-off message shown in place of the key hints until the next key
/// press.
#[derive(Debug, Clone)]
struct Note {
    text: String,
    error: bool,
}

/// The state of the whole interface.
#[derive(Debug, Clone)]
pub struct App {
    theme: Theme,
    tz: TimeZone,
    now: i64,

    width: usize,
    height: usize,
    /// Taps and the scroll wheel. Reporting them also takes over text
    /// selection in most terminals, so a key switches it off.
    mouse: bool,
    screen: Screen,
    /// The first row of the key list while the help is open. It matters when
    /// the window is too short for all of it.
    help: Option<usize>,
    note: Option<Note>,

    head: Option<Head>,
    /// Files with uncommitted changes.
    dirty: usize,

    log: LogState,
    diff: DiffState,
}

/// The keys of a screen, in the groups the help shows them in.
type Help = &'static [(&'static str, &'static [(&'static str, &'static str)])];

const LOG_HELP: Help = &[
    (
        "Move",
        &[
            ("j k ↑ ↓", "move"),
            ("space b", "page down, up"),
            ("d u", "half a page"),
            ("g G", "top, bottom"),
        ],
    ),
    (
        "Read",
        &[
            ("enter", "open the commit"),
            ("/", "filter; q clears"),
            ("y", "copy the hash"),
        ],
    ),
    (
        "Other",
        &[("r", "reload"), ("m", "mouse on, off"), ("q", "quit")],
    ),
];

const DIFF_HELP: Help = &[
    (
        "Move",
        &[
            ("j k ↑ ↓", "scroll"),
            ("space b", "page down, up"),
            ("d u", "half a page"),
            ("g G", "top, bottom"),
            ("n p", "next, previous file"),
            ("] [", "next, previous hunk"),
            ("t", "list of files"),
            ("J K", "next, previous commit"),
        ],
    ),
    (
        "View",
        &[
            ("enter", "show or hide a file"),
            ("s", "side by side"),
            ("w", "wrap long lines"),
            ("h l ← →", "pan when not wrapped"),
            ("#", "line numbers"),
            ("+ -", "more, less context"),
        ],
    ),
    (
        "Other",
        &[
            ("y", "copy the hash"),
            ("r", "reload"),
            ("m", "mouse on, off"),
            ("q", "back"),
        ],
    ),
];

/// The width from which the help is laid out in two columns, so that it
/// fits a window that is wide and short.
const HELP_COLUMNS: usize = 72;
/// The cells between the two columns of the help.
const HELP_GAP: usize = 4;

/// Rows the wheel moves per notch.
const WHEEL_STEP: isize = 3;

impl App {
    pub fn new(options: Options) -> Self {
        Self {
            theme: options.theme,
            tz: options.tz,
            now: options.now,
            width: 0,
            height: 0,
            mouse: true,
            screen: Screen::Log,
            help: None,
            note: None,
            head: None,
            dirty: 0,
            log: LogState::loading(0, String::new()),
            diff: DiffState::default(),
        }
    }

    /// What to read first: the log, the branch name and the work tree
    /// status, side by side.
    pub fn start(&self) -> Vec<Effect> {
        let generation = self.log.generation;
        [
            Request::StartLog { generation },
            Request::Head,
            Request::Dirty,
        ]
        .map(Effect::Git)
        .into()
    }

    /// Whether the terminal should report taps and the wheel.
    pub fn mouse(&self) -> bool {
        self.mouse
    }

    /// The size the interface was last told the window has.
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Handles one message.
    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        let mut effects = self.handle(msg);
        // Whatever happened may have brought commits into view whose sizes
        // are not known yet.
        effects.extend(self.want_stats());
        effects
    }

    fn handle(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Now(now) => {
                self.now = now;
                self.clamp_log();
                Vec::new()
            }
            Msg::Resize { width, height } => {
                (self.width, self.height) = (width.into(), height.into());
                self.scroll_help(0);
                self.clamp_log();
                self.relayout();
                self.pull().into_iter().collect()
            }
            Msg::Head(head) => {
                if let Ok(head) = head {
                    self.head = Some(head);
                }
                Vec::new()
            }
            Msg::Dirty(Ok(files)) => {
                self.set_dirty(files);
                Vec::new()
            }
            Msg::Dirty(Err(e)) => {
                self.set_error(&e);
                Vec::new()
            }
            Msg::Log { generation, batch } => self.log_arrived(generation, batch),
            Msg::Stats { hashes, result } => {
                self.stats_arrived(hashes, result);
                Vec::new()
            }
            Msg::Diff { request, result } => {
                self.diff_arrived(request, result);
                Vec::new()
            }
            Msg::Key(key) => self.key(key),
            Msg::Paste(text) => {
                if self.screen == Screen::Log && self.log.typing && self.help.is_none() {
                    self.paste_filter(&text);
                    return self.pull().into_iter().collect();
                }
                Vec::new()
            }
            Msg::Wheel(wheel) => {
                let delta = match wheel {
                    Wheel::Up => -WHEEL_STEP,
                    Wheel::Down => WHEEL_STEP,
                };
                if self.help.is_some() {
                    self.scroll_help(delta);
                } else if self.screen == Screen::Diff {
                    self.scroll_diff(delta);
                } else {
                    self.move_log(delta);
                    return self.pull().into_iter().collect();
                }
                Vec::new()
            }
            Msg::Click { row } => {
                if self.help.take().is_some() {
                    return Vec::new();
                }
                match self.screen {
                    Screen::Diff => {
                        self.click_diff(row.into());
                        Vec::new()
                    }
                    Screen::Log => self.click_log(row.into()),
                }
            }
        }
    }

    fn key(&mut self, key: Key) -> Vec<Effect> {
        self.note = None;
        if key == Key::CtrlC {
            return vec![Effect::Quit];
        }
        if self.help.is_some() {
            // The keys that scroll do so only when there is more to see, so
            // that otherwise any key closes.
            match key {
                Key::Char('j') | Key::Down if self.help_overflows() => self.scroll_help(1),
                Key::Char('k') | Key::Up if self.help_overflows() => self.scroll_help(-1),
                _ => self.help = None,
            }
            return Vec::new();
        }
        if self.screen == Screen::Log && self.log.typing {
            return self.filter_key(key);
        }
        match key {
            Key::Char('?') => {
                self.help = Some(0);
                Vec::new()
            }
            Key::Char('m') => {
                self.mouse = !self.mouse;
                self.say(if self.mouse {
                    "mouse on"
                } else {
                    "mouse off: the terminal selects text again"
                });
                Vec::new()
            }
            _ if self.screen == Screen::Diff => self.diff_key(key),
            _ => self.log_key(key),
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.note = Some(Note {
            text: text.into(),
            error: false,
        });
    }

    /// Shows an error in place of the key hints. It may quote the
    /// repository, so it is cleaned like any other text from there.
    fn set_error(&mut self, e: &git::Error) {
        self.note = Some(Note {
            text: clean(&e.to_string()).into_owned(),
            error: true,
        });
    }

    /// Draws the current screen: exactly as many rows as the window has,
    /// none wider than it.
    pub fn view(&self) -> Vec<Line<'static>> {
        let lines = if self.width == 0 || self.height == 0 {
            Vec::new() // the window size has not arrived yet
        } else if self.help.is_some() {
            self.help_view()
        } else if self.screen == Screen::Diff {
            self.diff_view()
        } else {
            self.log_view()
        };
        self.frame(lines)
    }

    /// Fits rows to the window, whatever the screens produced. This is the
    /// safety net under every other width calculation.
    fn frame(&self, lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
        let mut lines: Vec<_> = lines
            .into_iter()
            .take(self.height)
            .map(|line| render::clip(line, self.width))
            .collect();
        lines.resize_with(self.height, Line::default);
        lines
    }

    /// Draws left and right text at the two ends of a row. The right text
    /// gives way first when they do not both fit.
    fn bar(&self, mut left: Vec<Span<'static>>, right: Span<'static>) -> Line<'static> {
        let (lw, rw) = (spans_width(&left), width(&right.content));
        if lw + 1 + rw > self.width {
            return Line::from(render::fit(left, self.width));
        }
        left.push(Span::raw(" ".repeat(self.width - lw - rw)));
        left.push(right);
        Line::from(left)
    }

    /// The bottom row: the pending note if there is one, the key hints
    /// otherwise. The hints come most useful first, and as many are shown
    /// as the window has room for, so a wide window teaches more keys.
    fn footer(&self, hints: &[&str]) -> Line<'static> {
        if let Some(note) = &self.note {
            let style = if note.error {
                self.theme.error
            } else {
                Style::new()
            };
            return Span::styled(truncate(&note.text, self.width).into_owned(), style).into();
        }
        let mut shown = String::new();
        for hint in hints {
            if shown.is_empty() {
                shown.push_str(hint);
            } else if width(&shown) + 2 + width(hint) <= self.width {
                shown.push_str("  ");
                shown.push_str(hint);
            } else {
                break;
            }
        }
        self.dim(truncate(&shown, self.width))
    }

    fn dim(&self, text: impl Into<String>) -> Line<'static> {
        Span::styled(text.into(), self.theme.dim).into()
    }

    /// The number of rows between the bars at the top and the footer.
    fn body_height(&self, bars: usize) -> usize {
        self.height.saturating_sub(bars + 1).max(1)
    }

    /// Pads the rows of a screen to the row above the footer, or cuts them
    /// off there.
    fn fill_body(&self, lines: &mut Vec<Line<'static>>) {
        lines.resize_with(self.height.saturating_sub(1), Line::default);
    }

    /// The whole key list of the current screen: a title, then each group
    /// under its heading. A wide window gets the groups in two columns.
    fn help_lines(&self) -> Vec<Line<'static>> {
        let th = &self.theme;
        let (title, groups) = match self.screen {
            Screen::Log => ("Keys · log", LOG_HELP),
            Screen::Diff => ("Keys · diff", DIFF_HELP),
        };
        let mut blocks: Vec<Vec<Line<'static>>> = groups
            .iter()
            .map(|(heading, keys)| {
                let mut block = vec![Line::from(Span::styled(*heading, th.dim))];
                block.extend(keys.iter().map(|(key, what)| {
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(pad(key, 9), th.bold),
                        Span::raw(*what),
                    ])
                }));
                block
            })
            .collect();

        let mut lines = vec![Line::from(Span::styled(title, th.title))];
        if self.width < HELP_COLUMNS {
            lines.extend(blocks.into_iter().flatten());
            return lines;
        }
        // The groups stay in order, divided where the two columns come out
        // closest in height.
        let rows = |blocks: &[Vec<Line<'_>>]| blocks.iter().map(Vec::len).sum::<usize>();
        let cut = (1..blocks.len())
            .min_by_key(|&cut| rows(&blocks[..cut]).max(rows(&blocks[cut..])))
            .unwrap_or(blocks.len());
        let right = blocks.split_off(cut).concat();
        let left = blocks.concat();
        // The right column starts just past the left one, not at the middle
        // of the window, which in a wide one is far away.
        let widest = left.iter().map(|line| spans_width(&line.spans)).max();
        let column = (widest.unwrap_or(0) + HELP_GAP).min(self.width / 2);
        let mut right = right.into_iter();
        for line in left {
            let mut spans = line.spans;
            if let Some(other) = right.next() {
                let gap = column.saturating_sub(spans_width(&spans));
                spans.push(Span::raw(" ".repeat(gap)));
                spans.extend(other.spans);
            }
            lines.push(Line::from(spans));
        }
        // The right column can be the longer one.
        let indent = " ".repeat(column);
        lines.extend(right.map(|line| {
            let mut spans = vec![Span::raw(indent.clone())];
            spans.extend(line.spans);
            Line::from(spans)
        }));
        lines
    }

    fn help_len(&self) -> usize {
        self.help_lines().len()
    }

    /// Reports whether the key list is longer than the window, the last row
    /// of which says how to leave.
    fn help_overflows(&self) -> bool {
        self.help_len() > self.height.saturating_sub(1)
    }

    fn scroll_help(&mut self, delta: isize) {
        let last = (self.help_len() + 1).saturating_sub(self.height);
        if let Some(top) = &mut self.help {
            *top = top.saturating_add_signed(delta).min(last);
        }
    }

    fn help_view(&self) -> Vec<Line<'static>> {
        let top = self.help.unwrap_or_default();
        let mut lines: Vec<_> = self.help_lines().into_iter().skip(top).collect();
        // Keep the way out on screen even when the list is cut short.
        self.fill_body(&mut lines);
        let hint = if self.help_overflows() {
            "j/k scroll · any other key closes"
        } else {
            "any key closes"
        };
        lines.push(self.dim(truncate(hint, self.width)));
        lines
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| width(&span.content)).sum()
}

#[cfg(test)]
mod tests;
