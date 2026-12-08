//! The log screen: loading, the cursor, the filter, date groups and the
//! sizes of commits.

use std::collections::HashMap;

use ratatui::text::{Line, Span};

use super::{App, Effect, Key, Request, Screen, Target};
use crate::git::{self, Batch, Commit, Stat, Tail};
use crate::render::{self, Calendar, DateGroup, clean, trim_last, truncate_left, wrap_prose};

/// How far past the cursor the log is loaded. The rest stays in git until
/// the cursor gets near it.
const LOG_AHEAD: usize = 300;

/// The most commits one request for sizes asks about.
const STATS_BATCH: usize = 64;

#[derive(Debug, Clone, Default)]
pub(super) struct LogState {
    /// Counts restarts of the log, so a batch from a log that has been
    /// replaced can be told apart and dropped.
    pub(super) generation: u64,
    commits: Vec<Commit>,
    /// git has commits that are not loaded yet.
    more: bool,
    /// A read is in flight.
    pulling: bool,
    /// Load to the end: the filter and `G` need every commit.
    want_all: bool,
    /// Keep the cursor on the last row while loading.
    seek_end: bool,
    error: Option<git::Error>,

    cursor: usize,
    /// The row at the top of the window.
    pub(super) top: usize,
    /// Set once the cursor has been moved, after which data that arrives
    /// must not move it.
    touched: bool,
    /// The hash of the commit to put the cursor back on when a reloaded log
    /// reaches it.
    reselect: Option<String>,

    filter: String,
    pub(super) typing: bool,
    /// The index of the commit that was selected when typing began. Giving
    /// the filter up goes back to it.
    origin: Option<usize>,
    /// Indexes the commits that pass the filter. It is unused when the
    /// filter is empty.
    matches: Vec<usize>,

    /// How much each commit changed, by hash, for those that have been
    /// measured: `None` where git could not say. A commit's size never
    /// changes, so this is carried over when the log is reloaded.
    sizes: HashMap<String, Option<Stat>>,
    /// A request for sizes has not been answered. It too survives a
    /// reload, since the answer still arrives.
    measuring: bool,
}

/// One line of the body of the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// The header of the date group of the rows below it.
    Header(DateGroup),
    /// A row of the list, by its number.
    Row(usize),
}

impl LogState {
    /// A log whose first batch has been asked for and not arrived.
    pub(super) fn loading(generation: u64, filter: String) -> Self {
        Self {
            generation,
            pulling: true,
            want_all: !filter.is_empty(),
            filter,
            ..Self::default()
        }
    }
}

impl App {
    /// Asks for the next batch of commits when the log is wanted further
    /// than it is loaded.
    pub(super) fn pull(&mut self) -> Option<Effect> {
        let l = &mut self.log;
        if l.pulling || !l.more {
            return None;
        }
        let loaded_ahead = l.commits.len() > l.cursor + 2 * self.height + LOG_AHEAD;
        if loaded_ahead && !l.want_all && l.reselect.is_none() {
            return None;
        }
        l.pulling = true;
        let generation = l.generation;
        Some(Effect::Git(Request::NextLog { generation }))
    }

    pub(super) fn log_arrived(&mut self, generation: u64, batch: Batch) -> Vec<Effect> {
        if generation != self.log.generation {
            return Vec::new();
        }
        let l = &mut self.log;
        l.pulling = false;
        l.more = batch.tail == Tail::More;
        if let Tail::Failed(e) = batch.tail {
            l.error = Some(e);
        }
        let first = l.commits.len();
        l.commits.extend(batch.commits);
        if !l.filter.is_empty() {
            let query = l.filter.to_lowercase();
            let new = l.commits.iter().enumerate().skip(first);
            l.matches
                .extend(new.filter(|(_, c)| matches(c, &query)).map(|(i, _)| i));
        }
        if let Some(hash) = &self.log.reselect {
            let found = self.log.commits[first..]
                .iter()
                .position(|c| &c.hash == hash);
            if let Some(i) = found {
                self.log.cursor = self.row_of(first + i);
                self.log.touched = true;
            }
            if found.is_some() || !self.log.more {
                self.log.reselect = None;
            }
        }
        if self.log.seek_end {
            self.log.cursor = self.log_rows().saturating_sub(1);
            self.log.seek_end = self.log.more;
        }
        self.clamp_log();
        self.pull().into_iter().collect()
    }

    /// Asks for the sizes of the commits in view, and of those a window
    /// further down, that have none yet: one request at a time, and only
    /// while the log is on screen. Called after every message.
    pub(super) fn want_stats(&mut self) -> Option<Effect> {
        let shown = self.screen == Screen::Log && self.width > 0 && self.height > 0;
        if !shown || self.log.measuring {
            return None;
        }
        let h = self.body_height(self.log_bars());
        let top = self.log.top;
        let end = self.log_rows().min(top + 2 * h);
        let hashes: Vec<String> = (top..end)
            .filter_map(|row| self.commit_at(row))
            .filter(|c| !self.log.sizes.contains_key(&c.hash))
            .take(STATS_BATCH)
            .map(|c| c.hash.clone())
            .collect();
        if hashes.is_empty() {
            return None;
        }
        self.log.measuring = true;
        Some(Effect::Git(Request::Stats { hashes }))
    }

    /// Records the sizes of the commits `hashes`. Each gets an entry
    /// whatever the answer, so none is asked about twice: git leaves out
    /// a commit that changed nothing, and one that git could not measure
    /// shows no size.
    pub(super) fn stats_arrived(
        &mut self,
        hashes: Vec<String>,
        result: Result<Vec<(String, Stat)>, git::Error>,
    ) {
        let sizes = &mut self.log.sizes;
        self.log.measuring = false;
        match result {
            Ok(stats) => {
                for (hash, stat) in stats {
                    sizes.insert(hash, Some(stat));
                }
                for hash in hashes {
                    sizes.entry(hash).or_insert(Some(Stat::default()));
                }
            }
            Err(_) => {
                for hash in hashes {
                    sizes.insert(hash, None);
                }
            }
        }
    }

    /// The size of a commit, where it is known.
    fn size_of(&self, c: &Commit) -> Option<Stat> {
        self.log.sizes.get(&c.hash).copied().flatten()
    }

    /// Starts the log again, with the branch name and the work tree status.
    /// The cursor goes back to the commit it was on once that has loaded;
    /// rows may have appeared above it.
    fn reload_log(&mut self) -> Vec<Effect> {
        let reselect = match self.commit_at(self.log.cursor) {
            Some(c) if self.log.touched => Some(c.hash.clone()),
            // A reload that overtakes a reload finds the list empty: the
            // commit to go back to is the one the first was waiting for.
            _ => self.log.reselect.take(),
        };
        let generation = self.log.generation + 1;
        self.log = LogState {
            reselect,
            sizes: std::mem::take(&mut self.log.sizes),
            measuring: self.log.measuring,
            ..LogState::loading(generation, std::mem::take(&mut self.log.filter))
        };
        [
            Request::StartLog { generation },
            Request::Head,
            Request::Dirty,
        ]
        .map(Effect::Git)
        .into()
    }

    /// Reports whether the first row of the log stands for uncommitted
    /// changes.
    fn has_dirty_row(&self) -> bool {
        self.dirty > 0 && self.log.filter.is_empty()
    }

    /// Records the number of changed files. The row this adds or removes at
    /// the top must not change which commit is selected.
    pub(super) fn set_dirty(&mut self, files: usize) {
        let had = self.has_dirty_row();
        self.dirty = files;
        let has = self.has_dirty_row();
        let l = &mut self.log;
        if has && !had && l.touched {
            l.cursor += 1;
            l.top += 1;
        } else if had && !has {
            l.cursor = l.cursor.saturating_sub(1);
            l.top = l.top.saturating_sub(1);
        }
        self.clamp_log();
    }

    /// The number of rows in the list.
    pub(super) fn log_rows(&self) -> usize {
        let commits = if self.log.filter.is_empty() {
            self.log.commits.len()
        } else {
            self.log.matches.len()
        };
        commits + usize::from(self.has_dirty_row())
    }

    /// Returns the index of the commit on a row, or `None` for the
    /// uncommitted-changes row and for rows that do not exist.
    fn commit_index(&self, row: usize) -> Option<usize> {
        let row = row.checked_sub(usize::from(self.has_dirty_row()))?;
        let index = if self.log.filter.is_empty() {
            row
        } else {
            *self.log.matches.get(row)?
        };
        (index < self.log.commits.len()).then_some(index)
    }

    /// Returns the commit on a row, where [`App::commit_index`] has one.
    /// Rows are not indexes into the commits: go through here.
    pub(super) fn commit_at(&self, row: usize) -> Option<&Commit> {
        self.commit_index(row).map(|i| &self.log.commits[i])
    }

    /// The commit under the cursor.
    pub(super) fn selected_commit(&self) -> Option<&Commit> {
        self.commit_at(self.log.cursor)
    }

    /// The row a loaded commit is on, given its index. Under a filter the
    /// commit has to be one that matches.
    fn row_of(&self, commit: usize) -> usize {
        let row = if self.log.filter.is_empty() {
            commit
        } else {
            self.log.matches.partition_point(|&m| m < commit)
        };
        row + usize::from(self.has_dirty_row())
    }

    /// The error that ended the log, wrapped to the window. It is drawn
    /// between the title and the rows.
    fn log_error_lines(&self) -> Vec<String> {
        match &self.log.error {
            Some(e) => wrap_prose(&e.to_string(), self.width),
            None => Vec::new(),
        }
    }

    /// The number of rows above the list.
    fn log_bars(&self) -> usize {
        1 + self.log_error_lines().len()
    }

    pub(super) fn move_log(&mut self, delta: isize) {
        let cursor = self.log.cursor.saturating_add_signed(delta);
        self.put_cursor(cursor);
    }

    /// Moves the cursor to a row because the reader asked to, after which
    /// data that arrives must not move it.
    fn put_cursor(&mut self, row: usize) {
        let l = &mut self.log;
        l.cursor = row;
        l.touched = true;
        l.seek_end = false;
        l.reselect = None;
        self.clamp_log();
    }

    /// Works out what the body of the log shows when row `top` is the
    /// first row in it: at most `h` lines, each the header of a date group
    /// or a row. A header goes above every row whose group differs from
    /// the row before it, and above the first row whatever came before, so
    /// that the date in view is always on screen. The uncommitted-changes
    /// row belongs to no group. The view, taps and scrolling all go through
    /// here, so they agree on where everything is.
    fn window(&self, top: usize, h: usize) -> Vec<Entry> {
        let calendar = Calendar::new(self.now, &self.tz);
        let mut out = Vec::with_capacity(h);
        let mut group = None;
        for row in top..self.log_rows() {
            if out.len() >= h {
                break;
            }
            if let Some(c) = self.commit_at(row) {
                let here = calendar.group(c.time);
                // A body of one line has no room for a header and a row:
                // the row wins.
                if group != Some(here) && !(out.is_empty() && h == 1) {
                    out.push(Entry::Header(here));
                    if out.len() >= h {
                        break;
                    }
                }
                group = Some(here);
            }
            out.push(Entry::Row(row));
        }
        out
    }

    /// The rows a window shows.
    fn window_rows(&self, top: usize, h: usize) -> Vec<usize> {
        let entries = self.window(top, h).into_iter();
        entries
            .filter_map(|e| match e {
                Entry::Row(row) => Some(row),
                Entry::Header(_) => None,
            })
            .collect()
    }

    /// The first top row, from `from` on, of a window that shows `row`.
    /// That puts `row` as low in the body as it can go. Every row takes at
    /// least a line, so the search starts no more than a body above `row`.
    fn top_showing(&self, row: usize, from: usize, h: usize) -> usize {
        let mut top = from.max((row + 1).saturating_sub(h));
        while top < row && !self.window(top, h).contains(&Entry::Row(row)) {
            top += 1;
        }
        top
    }

    /// Keeps the cursor on a row and its row on screen, and the window no
    /// further down than it takes to show the last row.
    pub(super) fn clamp_log(&mut self) {
        let rows = self.log_rows();
        let h = self.body_height(self.log_bars());
        self.log.cursor = self.log.cursor.min(rows.saturating_sub(1));
        if rows == 0 {
            self.log.top = 0;
            return;
        }
        let (cursor, top) = (self.log.cursor, self.log.top);
        let top = if cursor < top {
            cursor
        } else {
            self.top_showing(cursor, top, h)
        };
        self.log.top = top.min(self.top_showing(rows - 1, 0, h));
    }

    /// Turns a page, or half of one, and takes the cursor along. Down, the
    /// window moves by the rows it showed; up, at most so far that the row
    /// above it comes into view. Either way no row goes by unseen, and when
    /// the window cannot move the cursor still does.
    fn page_log(&mut self, down: bool, half: bool) {
        let rows = self.log_rows();
        if rows == 0 {
            return;
        }
        let h = self.body_height(self.log_bars());
        let (top, cursor) = (self.log.top, self.log.cursor);
        let shown = self.window_rows(top, h).len().max(1);
        let step = if half { (shown / 2).max(1) } else { shown };
        let new_top = if down {
            (top + step).min(self.top_showing(rows - 1, 0, h)).max(top)
        } else if top == 0 {
            0
        } else {
            let farthest = self.top_showing(top - 1, 0, h);
            if half {
                top.saturating_sub(step).max(farthest)
            } else {
                farthest
            }
        };
        let moved = if new_top == top {
            step
        } else {
            new_top.abs_diff(top)
        };
        let mut target = if down {
            cursor + moved
        } else {
            cursor.saturating_sub(moved)
        };
        let window = self.window_rows(new_top, h);
        if let (Some(&first), Some(&last)) = (window.first(), window.last()) {
            target = target.clamp(first, last);
        }
        target = if down {
            target.max(cursor + 1).min(rows - 1)
        } else {
            target.min(cursor.saturating_sub(1))
        };
        self.log.top = new_top;
        self.put_cursor(target);
    }

    pub(super) fn log_key(&mut self, key: Key) -> Vec<Effect> {
        match key {
            // q goes back one level: out of a filter first, then out of
            // chifle.
            Key::Char('q') if self.log.filter.is_empty() => return vec![Effect::Quit],
            Key::Char('q') | Key::Esc => {
                if !self.log.filter.is_empty() {
                    self.set_filter(String::new());
                }
            }
            Key::Char('j') | Key::Down => self.move_log(1),
            Key::Char('k') | Key::Up => self.move_log(-1),
            Key::Char(' ' | 'f') | Key::PageDown => self.page_log(true, false),
            Key::Char('b') | Key::PageUp => self.page_log(false, false),
            Key::Char('d') => self.page_log(true, true),
            Key::Char('u') => self.page_log(false, true),
            Key::Char('g') | Key::Home => self.move_log(isize::MIN),
            Key::Char('G') | Key::End => {
                self.move_log(isize::MAX);
                self.log.want_all = true;
                self.log.seek_end = self.log.more || self.log.pulling;
            }
            Key::Enter | Key::Char('l') | Key::Right => return self.open_selected(),
            Key::Char('/') => {
                self.log.typing = true;
                self.log.origin = self.commit_index(self.log.cursor);
            }
            Key::Char('y') => {
                if let Some(c) = self.selected_commit() {
                    let (hash, note) = (c.hash.clone(), format!("copied {}", c.short));
                    self.say(note);
                    return vec![Effect::Copy(hash)];
                }
            }
            Key::Char('r') => return self.reload_log(),
            _ => {}
        }
        self.pull().into_iter().collect()
    }

    /// Opens the row tapped on. A tap on a header or off the list does
    /// nothing.
    pub(super) fn click_log(&mut self, y: usize) -> Vec<Effect> {
        let bars = self.log_bars();
        let h = self.body_height(bars);
        let Some(line) = y.checked_sub(bars).filter(|&line| line < h) else {
            return Vec::new();
        };
        let Some(Entry::Row(row)) = self.window(self.log.top, h).get(line).copied() else {
            return Vec::new();
        };
        self.log.typing = false; // a filter being typed stays as it is
        self.put_cursor(row);
        self.open_selected()
    }

    /// Opens the diff of the row under the cursor.
    pub(super) fn open_selected(&mut self) -> Vec<Effect> {
        if self.log_rows() == 0 {
            return Vec::new();
        }
        let target = match self.selected_commit() {
            Some(c) => Target::Commit(c.hash.clone()),
            None => Target::Worktree,
        };
        // The cursor now names what is open, and has to keep doing so.
        self.log.reselect = None;
        self.log.touched = true;
        self.screen = Screen::Diff;
        vec![self.open_diff(target)]
    }

    /// Handles a key while the filter is being typed, when every plain key
    /// is text.
    pub(super) fn filter_key(&mut self, key: Key) -> Vec<Effect> {
        match key {
            Key::Enter => self.log.typing = false,
            Key::Esc => {
                self.set_filter(String::new());
                self.log.typing = false;
            }
            Key::Backspace if self.log.filter.is_empty() => self.log.typing = false,
            Key::Backspace => self.set_filter(trim_last(&self.log.filter).to_owned()),
            Key::CtrlU => self.set_filter(String::new()),
            Key::Char(c) => self.set_filter(format!("{}{c}", self.log.filter)),
            _ => {}
        }
        self.pull().into_iter().collect()
    }

    /// Adds pasted text to the filter being typed, without the line breaks
    /// and other control characters it may carry.
    pub(super) fn paste_filter(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if !text.is_empty() {
            self.set_filter(format!("{}{text}", self.log.filter));
        }
    }

    /// Changes the filter text. A new filter selects its first match.
    /// Emptying it while typing gives the search up and goes back to the
    /// commit it started from; clearing a filter that was entered keeps the
    /// selected commit, now among its neighbours.
    fn set_filter(&mut self, query: String) {
        let selected = if !query.is_empty() {
            None
        } else if self.log.typing {
            self.log.origin
        } else {
            self.commit_index(self.log.cursor)
        };
        let l = &mut self.log;
        // A filter needs every commit, to find all that match.
        l.want_all = !query.is_empty();
        l.seek_end = false;
        l.matches.clear();
        if !query.is_empty() {
            let lower = query.to_lowercase();
            let commits = l.commits.iter().enumerate();
            l.matches
                .extend(commits.filter(|(_, c)| matches(c, &lower)).map(|(i, _)| i));
        }
        l.filter = query;
        (l.cursor, l.top, l.reselect) = (0, 0, None);
        if let Some(commit) = selected {
            self.log.cursor = self.row_of(commit);
            self.log.touched = true;
        }
        self.clamp_log();
    }

    pub(super) fn log_view(&self) -> Vec<Line<'static>> {
        let now = self.now;
        let l = &self.log;
        let th = &self.theme;
        let h = self.body_height(self.log_bars());
        let rows = self.log_rows();
        let mut lines = vec![self.log_title()];

        let waiting = l.pulling || l.more;
        if l.error.is_some() {
            let error = self.log_error_lines().into_iter();
            lines.extend(error.map(|row| Line::from(Span::styled(row, th.error))));
        } else if rows == 0 {
            lines.push(self.dim(match (waiting, l.filter.is_empty()) {
                (true, _) => "  Loading…",
                (false, false) => "  No commits match",
                (false, true) => "  No commits yet",
            }));
        }
        for entry in self.window(l.top, h) {
            lines.push(match entry {
                Entry::Header(group) => render::group_row(&group.label(), self.width, th),
                Entry::Row(row) => {
                    let selected = row == l.cursor;
                    match self.commit_at(row) {
                        Some(c) => {
                            let size = self.size_of(c);
                            render::log_row(c, size, self.width, selected, now, th)
                        }
                        None => render::dirty_row(self.dirty, self.width, selected, th),
                    }
                }
            });
        }
        self.fill_body(&mut lines);

        let filter = clean(&l.filter);
        lines.push(if l.typing {
            // The end of the text is what is being typed, so that is the
            // part to keep when it is too long. One cell is the cursor's.
            let text = format!("/{filter}");
            let text = truncate_left(&text, self.width.saturating_sub(1)).into_owned();
            Line::from(vec![Span::raw(text), Span::styled(" ", th.selected)])
        } else if !l.filter.is_empty() && self.note.is_none() {
            self.footer(&[&format!("/{filter}"), "q clears", "↵ open"])
        } else {
            self.footer(&[
                "↵ open", "/ filter", "? help", "q quit", "j/k move", "g/G ends", "y copy",
                "r reload",
            ])
        });
        lines
    }

    fn log_title(&self) -> Line<'static> {
        let l = &self.log;
        let th = &self.theme;
        let mut left = vec![Span::styled("chifle", th.accent)];
        if let Some(head) = &self.head {
            let name = match head {
                git::Head::Branch { name, .. } => clean(name).into_owned(),
                git::Head::Detached { short } => format!("detached {}", clean(short)),
            };
            left.push(Span::styled(" · ", th.dim));
            left.push(Span::styled(name, th.head));
        }
        let mut count = l.commits.len().to_string();
        if l.more || l.pulling {
            count.push('+');
        }
        if !l.filter.is_empty() {
            count = format!("{}/{count}", l.matches.len());
        }
        self.bar(left, Span::styled(count, th.dim))
    }

    /// Whether the log has rows that git has not delivered yet.
    pub(super) fn log_unfinished(&self) -> bool {
        self.log.more || self.log.pulling
    }

    /// The row the cursor is on.
    pub(super) fn log_cursor(&self) -> usize {
        self.log.cursor
    }
}

/// Reports whether a commit passes the filter: the text, ignoring case,
/// occurs in its subject, author or a ref name, or starts its hash. `query`
/// is already in lower case.
fn matches(c: &Commit, query: &str) -> bool {
    c.subject.to_lowercase().contains(query)
        || c.author.to_lowercase().contains(query)
        || c.hash.starts_with(query)
        || c.refs.iter().any(|r| r.name.to_lowercase().contains(query))
}
