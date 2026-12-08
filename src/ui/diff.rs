//! The diff screen: loading, scrolling, collapsing files, context, the two
//! layouts, and the list of its files.

use ratatui::text::{Line, Span};

use super::{App, Effect, Key, Request, Screen, Target};
use crate::git::{self, Diff};
use crate::render::{
    self, DiffView, Layout, LineRef, ListScale, RowKind, SPLIT_MIN_WIDTH, pad, plain, truncate,
    wrap_prose,
};

const DEFAULT_CONTEXT: u32 = 3;
/// How many cells one key press pans an unwrapped diff.
const PAN_STEP: usize = 8;
/// The amounts of context the + and - keys move through.
const CONTEXT_STEPS: [u32; 6] = [0, 1, 3, 10, 30, 100];
/// The rows above the body: the title and the pinned row.
const BARS: usize = 2;
/// The rows above the list of files: its title.
const LIST_BARS: usize = 1;
/// Until `s` is pressed, a window this wide shows hunks side by side.
pub(super) const AUTO_SPLIT_WIDTH: usize = 160;

#[derive(Debug, Clone)]
pub(super) struct DiffState {
    /// Numbers the loads, so a diff that arrives after the user has moved on
    /// can be dropped.
    request: u64,
    target: Target,
    error: Option<git::Error>,
    diff: Option<Diff>,
    /// The diff laid out for the window. It is missing while there is no
    /// diff, and until the window size is known.
    layout: Option<Layout>,
    top: usize,

    /// How diffs are shown: wrapping, panning, line numbers, and the files
    /// shown or hidden by hand. All but the last outlive the diff they were
    /// set on.
    view: DiffView,
    context: u32,
    /// Where to put the view once a reload of the same diff arrives.
    anchor: Option<Anchor>,
    /// Side by side or not, once `s` has chosen; until then the width of
    /// the window decides. The choice holds for every diff after it.
    split: Option<bool>,
    /// The list of files, while it is open.
    list: Option<FileList>,
}

/// The list of the diff's files, which fills the window in place of the
/// diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileList {
    cursor: usize,
    /// The file in the first row of the window.
    top: usize,
}

impl Default for DiffState {
    fn default() -> Self {
        Self {
            request: 0,
            target: Target::Worktree,
            error: None,
            diff: None,
            layout: None,
            top: 0,
            view: DiffView {
                wrap: true,
                ..DiffView::default()
            },
            context: DEFAULT_CONTEXT,
            anchor: None,
            split: None,
            list: None,
        }
    }
}

/// Names a row in a way that survives a reload, by its distance from
/// something a reload can find again.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    place: Place,
    /// How many rows further down the row is.
    offset: isize,
}

#[derive(Debug, Clone, Copy)]
enum Place {
    /// The header of a file.
    Header(usize),
    /// A line of a file.
    Line(usize, LineRef),
    /// The end of the diff.
    End,
}

impl App {
    /// Shows the diff of a commit or of the work tree, starting at its top.
    pub(super) fn open_diff(&mut self, target: Target) -> Effect {
        let d = &mut self.diff;
        d.target = target;
        (d.diff, d.layout, d.error, d.anchor, d.list) = (None, None, None, None, None);
        (d.top, d.view.x_offset) = (0, 0);
        d.view.collapse.clear();
        self.load_diff()
    }

    /// Asks for the diff of the current target and context. What is on
    /// screen stays there until the reply arrives.
    fn load_diff(&mut self) -> Effect {
        let d = &mut self.diff;
        d.request += 1;
        Effect::Git(Request::Diff {
            request: d.request,
            target: d.target.clone(),
            context: d.context,
        })
    }

    pub(super) fn diff_arrived(&mut self, request: u64, result: Result<Diff, git::Error>) {
        let d = &mut self.diff;
        if request != d.request {
            return;
        }
        let anchor = d.anchor.take();
        // The list was of the files of the diff that is going.
        (d.layout, d.list) = (None, None);
        match result {
            Err(e) => {
                // The error takes the place of whatever was shown before.
                (d.diff, d.error, d.top) = (None, Some(e), 0);
                return;
            }
            Ok(diff) => (d.diff, d.error) = (Some(diff), None),
        }
        self.relayout();
        let d = &mut self.diff;
        if let (Some(anchor), Some(layout)) = (anchor, &d.layout) {
            let end = layout.rows.len();
            let base = match anchor.place {
                Place::Header(file) => layout.file_start.get(file).copied().unwrap_or(end),
                Place::Line(file, line) if file < layout.file_start.len() => {
                    layout.row_at_line(file, line)
                }
                Place::Line(..) | Place::End => end,
            };
            d.top = base.saturating_add_signed(anchor.offset);
        }
        self.clamp_diff();
    }

    /// Lays the diff out again after the width or a display setting changed,
    /// keeping the same content at the top of the window.
    pub(super) fn relayout(&mut self) {
        let side_by_side = self.side_by_side();
        let d = &mut self.diff;
        let Some(diff) = &d.diff else { return };
        if self.width == 0 {
            return;
        }
        let top = d.layout.as_ref().and_then(|l| l.rows.get(d.top));
        let seq = top.map(|row| row.seq);
        let line = top.and_then(|row| Some((row.file?, row.kind.line_ref()?)));
        d.view.width = self.width;
        d.view.side_by_side = side_by_side;
        let layout = render::layout_diff(diff, &d.view, &self.theme, &self.tz);
        if let Some(seq) = seq {
            d.top = layout.row_at_seq(seq);
            // Side by side, an added line shares its row with the deleted
            // line beside it, which comes earlier in the unified layout.
            // Its number finds that row where its place in the order does
            // not.
            if let Some((file, line)) = line {
                d.top = d.top.min(layout.row_at_line(file, line));
            }
        }
        d.layout = Some(layout);
        self.clamp_diff();
    }

    /// Whether hunks are laid out side by side in the window as it is.
    fn side_by_side(&self) -> bool {
        let auto = self.width >= AUTO_SPLIT_WIDTH;
        self.width >= SPLIT_MIN_WIDTH && self.diff.split.unwrap_or(auto)
    }

    /// Switches between the unified layout and side by side, for this diff
    /// and those after it.
    fn toggle_split(&mut self) {
        if self.width < SPLIT_MIN_WIDTH {
            self.say("too narrow for side by side");
            return;
        }
        let split = !self.side_by_side();
        self.diff.split = Some(split);
        self.diff.view.x_offset = 0;
        self.say(if split { "side by side" } else { "unified" });
        self.relayout();
    }

    fn diff_rows(&self) -> usize {
        self.diff.layout.as_ref().map_or(0, |l| l.rows.len())
    }

    fn clamp_diff(&mut self) {
        let last_top = self.diff_rows().saturating_sub(self.body_height(BARS));
        self.diff.top = self.diff.top.min(last_top);
    }

    pub(super) fn scroll_diff(&mut self, delta: isize) {
        if self.diff.list.is_some() {
            self.move_list(delta);
            return;
        }
        self.diff.top = self.diff.top.saturating_add_signed(delta);
        self.clamp_diff();
    }

    /// The file the top of the window is in, or `None` above the first file.
    fn current_file(&self) -> Option<usize> {
        let layout = self.diff.layout.as_ref()?;
        layout.rows.get(self.diff.top)?.file
    }

    pub(super) fn diff_key(&mut self, key: Key) -> Vec<Effect> {
        if self.diff.list.is_some() {
            self.list_key(key);
            return Vec::new();
        }
        let page = self.body_height(BARS).cast_signed();
        match key {
            Key::Char('q') | Key::Esc | Key::Backspace => {
                self.screen = Screen::Log;
                self.diff.request += 1; // a load still in flight is no longer wanted
                return self.pull().into_iter().collect();
            }
            Key::Char('j') | Key::Down => self.scroll_diff(1),
            Key::Char('k') | Key::Up => self.scroll_diff(-1),
            Key::Char(' ' | 'f') | Key::PageDown => self.scroll_diff(page),
            Key::Char('b') | Key::PageUp => self.scroll_diff(-page),
            Key::Char('d') => self.scroll_diff(page / 2),
            Key::Char('u') => self.scroll_diff(-(page / 2)),
            Key::Char('g') | Key::Home => self.diff.top = 0,
            Key::Char('G') | Key::End => self.scroll_diff(isize::MAX),
            Key::Char('n') => self.next_file(),
            Key::Char('p') => self.previous_file(),
            Key::Char(']') => self.next_hunk(),
            Key::Char('[') => self.previous_hunk(),
            Key::Char('t') => self.open_list(),
            Key::Char('s') => self.toggle_split(),
            Key::Char('J') => return self.step_commit(1),
            Key::Char('K') => return self.step_commit(-1),
            Key::Enter => self.toggle_file(),
            Key::Char('w') => {
                self.diff.view.wrap = !self.diff.view.wrap;
                self.diff.view.x_offset = 0;
                self.relayout();
            }
            Key::Char('#') => {
                self.diff.view.line_numbers = !self.diff.view.line_numbers;
                self.relayout();
            }
            Key::Char('l') | Key::Right => {
                let clipped = self.diff.layout.as_ref().is_some_and(|l| l.clipped);
                if !self.diff.view.wrap && clipped {
                    self.diff.view.x_offset += PAN_STEP;
                    self.relayout();
                }
            }
            Key::Char('h') | Key::Left => {
                if !self.diff.view.wrap && self.diff.view.x_offset > 0 {
                    self.diff.view.x_offset = self.diff.view.x_offset.saturating_sub(PAN_STEP);
                    self.relayout();
                }
            }
            Key::Char('+' | '=') => return self.step_context(1).into_iter().collect(),
            Key::Char('-' | '_') => return self.step_context(-1).into_iter().collect(),
            Key::Char('y') => {
                if let Some(c) = self.diff.diff.as_ref().and_then(|d| d.commit.as_ref()) {
                    let (hash, note) = (c.hash.clone(), format!("copied {}", c.short));
                    self.say(note);
                    return vec![Effect::Copy(hash)];
                }
            }
            Key::Char('r') => {
                self.keep_place();
                return vec![self.load_diff(), Effect::Git(Request::Dirty)];
            }
            _ => {}
        }
        Vec::new()
    }

    /// Puts the header of the next file at the top.
    fn next_file(&mut self) {
        let Some(layout) = &self.diff.layout else {
            return;
        };
        let top = self.diff.top;
        let Some(&start) = layout.file_start.iter().find(|&&start| start > top) else {
            if !layout.file_start.is_empty() {
                self.say("last file");
            }
            return;
        };
        self.diff.top = start;
        self.clamp_diff();
        if self.diff.top < start {
            // The end of the diff came before the header reached the top.
            self.say("last file");
        }
    }

    /// Puts the header of the previous file at the top, or the top of the
    /// diff when there is none above.
    fn previous_file(&mut self) {
        let Some(layout) = &self.diff.layout else {
            return;
        };
        if layout.file_start.is_empty() {
            return;
        }
        let top = self.diff.top;
        let above = layout.file_start.iter().rev().find(|&&start| start < top);
        self.diff.top = above.copied().unwrap_or(0);
    }

    /// Puts the next hunk header at the top.
    fn next_hunk(&mut self) {
        let Some(layout) = &self.diff.layout else {
            return;
        };
        let mut below = layout.rows.iter().enumerate().skip(self.diff.top + 1);
        let next = below.find(|(_, row)| row.kind == RowKind::HunkHeader);
        let Some((next, _)) = next else {
            self.say("last hunk");
            return;
        };
        self.diff.top = next;
        self.clamp_diff();
        if self.diff.top < next {
            // The end of the diff came before the header reached the top.
            self.say("last hunk");
        }
    }

    /// Puts the hunk header above the top of the window at the top.
    fn previous_hunk(&mut self) {
        let Some(layout) = &self.diff.layout else {
            return;
        };
        let above = &layout.rows[..self.diff.top.min(layout.rows.len())];
        match above
            .iter()
            .rposition(|row| row.kind == RowKind::HunkHeader)
        {
            Some(row) => self.diff.top = row,
            None => self.say("first hunk"),
        }
    }

    /// Shows the diff of the next or previous row of the log without going
    /// back to it.
    fn step_commit(&mut self, direction: isize) -> Vec<Effect> {
        let cursor = self.log_cursor();
        let mut row = cursor.checked_add_signed(direction);
        if direction > 0 && self.diff.target == Target::Worktree && self.selected_commit().is_some()
        {
            // The uncommitted changes are open but their row has gone, since
            // the work tree is clean again: the cursor is already on what
            // comes next.
            row = Some(cursor);
        }
        let Some(row) = row.filter(|&row| row < self.log_rows()) else {
            self.say(match direction > 0 {
                true if self.log_unfinished() => "still loading",
                true => "last commit",
                false => "first commit",
            });
            return Vec::new();
        };
        self.move_log(row.cast_signed() - cursor.cast_signed());
        let mut effects = self.open_selected();
        effects.extend(self.pull());
        effects
    }

    /// Shows the first hidden file in the window, or failing that hides the
    /// file the top of the window is in.
    fn toggle_file(&mut self) {
        let d = &self.diff;
        let (Some(layout), Some(diff)) = (&d.layout, &d.diff) else {
            return;
        };
        let window = || layout.rows.iter().skip(d.top).take(self.body_height(BARS));
        if let Some(hidden) = window().find(|row| row.kind == RowKind::Collapsed) {
            if let Some(file) = hidden.file {
                self.set_collapsed(file, false);
            }
            return;
        }
        // Above the first file, take the first one that starts in view.
        let in_view = || window().find(|row| row.kind == RowKind::FileHeader)?.file;
        let Some(file) = self.current_file().or_else(in_view) else {
            return;
        };
        if diff.files.get(file).is_some_and(render::can_collapse) {
            self.set_collapsed(file, true);
        }
    }

    fn set_collapsed(&mut self, file: usize, collapsed: bool) {
        let d = &mut self.diff;
        let (Some(layout), Some(diff)) = (&d.layout, &d.diff) else {
            return;
        };
        let (Some(f), Some(&header)) = (diff.files.get(file), layout.file_start.get(file)) else {
            return;
        };
        d.view.collapse.insert(f.name().to_owned(), collapsed);
        if collapsed && d.top > header {
            // The rows under the window's top are about to go: hold on to
            // the header, which stays.
            d.top = header;
        }
        self.relayout();
    }

    pub(super) fn click_diff(&mut self, y: usize) {
        if y == 0 || y + 1 >= self.height {
            return; // the title and the footer
        }
        if let Some(list) = self.diff.list {
            let file = self.list_top(list) + y - LIST_BARS;
            if self.diff_files() > file {
                self.jump_to_file(file);
            }
            return;
        }
        if y < BARS {
            self.open_list(); // the pinned row
            return;
        }
        let d = &self.diff;
        let (Some(layout), Some(diff)) = (&d.layout, &d.diff) else {
            return;
        };
        let Some(row) = layout.rows.get(d.top + y - BARS) else {
            return;
        };
        let Some(file) = row.file else { return };
        match row.kind {
            RowKind::Collapsed => self.set_collapsed(file, false),
            RowKind::FileHeader => {
                if let Some(f) = diff.files.get(file).filter(|f| render::can_collapse(f)) {
                    let collapsed = render::is_collapsed(&d.view.collapse, f);
                    self.set_collapsed(file, !collapsed);
                }
            }
            _ => {}
        }
    }

    /// Reloads the diff with more or less context around changes.
    fn step_context(&mut self, direction: isize) -> Option<Effect> {
        let current = CONTEXT_STEPS
            .iter()
            .position(|&step| step >= self.diff.context)
            .unwrap_or(CONTEXT_STEPS.len() - 1);
        let next = current
            .saturating_add_signed(direction)
            .min(CONTEXT_STEPS.len() - 1);
        if CONTEXT_STEPS[next] == self.diff.context {
            return None;
        }
        self.diff.context = CONTEXT_STEPS[next];
        self.say(format!("{} lines of context", self.diff.context));
        self.keep_place();
        Some(self.load_diff())
    }

    /// Remembers what is at the top of the window, for a reload that changes
    /// how many rows come before it.
    fn keep_place(&mut self) {
        let d = &mut self.diff;
        d.anchor = None;
        let Some(layout) = &d.layout else { return };
        let rows = &layout.rows;
        if d.top >= rows.len() {
            return;
        }
        // The first file header or line of code from the top down names the
        // place. The rows before it are notes and hunk headers, whose
        // distance to it does not depend on the amount of context.
        let named = |row: &render::DiffRow| match (row.kind, row.file) {
            (RowKind::FileHeader, Some(file)) => Some(Place::Header(file)),
            (kind, Some(file)) => kind.line_ref().map(|line| Place::Line(file, line)),
            _ => None,
        };
        let found = rows
            .iter()
            .enumerate()
            .skip(d.top)
            .find_map(|(i, row)| Some((i, named(row)?)));
        let (mut at, place) = found.unwrap_or((rows.len(), Place::End));
        while at > 0 && at < rows.len() && rows[at - 1].seq == rows[at].seq {
            at -= 1; // the top is a continuation row of a wrapped line
        }
        d.anchor = Some(Anchor {
            place,
            offset: d.top.cast_signed() - at.cast_signed(),
        });
    }

    pub(super) fn diff_view(&self) -> Vec<Line<'static>> {
        let now = self.now;
        let d = &self.diff;
        if let (Some(list), Some(diff)) = (d.list, &d.diff) {
            return self.list_view(list, diff);
        }
        let th = &self.theme;
        let file = self.current_file();

        // Until the diff arrives, the title comes from the row it was opened
        // from.
        let commit = match &d.diff {
            Some(diff) => diff.commit.as_ref(),
            None => self.selected_commit(),
        };
        let title = render::diff_title(commit, now);
        let position = match (file, &d.diff) {
            (Some(file), Some(diff)) => format!("{}/{}", file + 1, diff.files.len()),
            _ => String::new(),
        };
        let mut lines = vec![self.bar(
            vec![Span::styled(title, th.title)],
            Span::styled(position, th.dim),
        )];

        // The second row pins the name of the file being read once its
        // header has scrolled away, in the header's style. Until then it
        // holds the totals, in a style of their own so that they stand
        // apart from a header right below them.
        let at_header = || {
            let row = d.layout.as_ref().and_then(|l| l.rows.get(d.top));
            row.is_some_and(|row| row.kind == RowKind::FileHeader)
        };
        let (sticky, style) = match (&d.diff, file.and_then(|f| d.diff.as_ref()?.files.get(f))) {
            (None, _) => (String::new(), th.summary),
            (Some(_), Some(f)) if !at_header() => {
                (plain(&render::file_title(f, self.width, th)), th.sticky)
            }
            (Some(diff), _) => (plain(&render::summary(diff, th)), th.summary),
        };
        let sticky = pad(&truncate(&sticky, self.width), self.width);
        lines.push(Span::styled(sticky, style).into());

        if let Some(e) = &d.error {
            let error = wrap_prose(&e.to_string(), self.width).into_iter();
            lines.extend(error.map(|row| Line::from(Span::styled(row, th.error))));
        } else if let Some(layout) = &d.layout {
            let window = layout.rows.iter().skip(d.top).take(self.body_height(BARS));
            lines.extend(window.map(|row| row.line.clone()));
        } else {
            lines.push(self.dim("  Loading…"));
        }
        self.fill_body(&mut lines);

        let mut hints = vec!["n/p file", "t files", "q back", "? help"];
        if !d.view.wrap {
            hints.insert(0, "h/l pan");
        }
        if self.width >= SPLIT_MIN_WIDTH {
            hints.push("s split");
        }
        hints.extend(["w wrap", "]/[ hunk", "J/K commit", "# numbers"]);
        lines.push(self.footer(&hints));
        lines
    }

    fn diff_files(&self) -> usize {
        self.diff.diff.as_ref().map_or(0, |d| d.files.len())
    }

    /// Opens the list of files on the file the top of the window is in.
    fn open_list(&mut self) {
        if self.diff_files() == 0 {
            return;
        }
        let cursor = self.current_file().unwrap_or(0);
        self.diff.list = Some(FileList { cursor, top: 0 });
        self.move_list(0);
    }

    fn list_key(&mut self, key: Key) {
        let Some(list) = self.diff.list else { return };
        let page = self.body_height(LIST_BARS).cast_signed();
        match key {
            Key::Char('j') | Key::Down => self.move_list(1),
            Key::Char('k') | Key::Up => self.move_list(-1),
            Key::Char(' ' | 'f') | Key::PageDown => self.move_list(page),
            Key::Char('b') | Key::PageUp => self.move_list(-page),
            Key::Char('d') => self.move_list((page / 2).max(1)),
            Key::Char('u') => self.move_list(-(page / 2).max(1)),
            Key::Char('g') | Key::Home => self.move_list(isize::MIN),
            Key::Char('G') | Key::End => self.move_list(isize::MAX),
            Key::Enter | Key::Char('l') | Key::Right => self.jump_to_file(list.cursor),
            Key::Char('q' | 't' | 'h') | Key::Esc | Key::Backspace | Key::Left => {
                self.diff.list = None;
            }
            _ => {}
        }
    }

    /// Moves the cursor of the list, and the window with it.
    fn move_list(&mut self, delta: isize) {
        let last = self.diff_files().saturating_sub(1);
        let Some(mut list) = self.diff.list else {
            return;
        };
        list.cursor = list.cursor.saturating_add_signed(delta).min(last);
        list.top = self.list_top(list);
        self.diff.list = Some(list);
    }

    /// The first file in the window of the list: where it was, moved as
    /// little as keeps the cursor in view.
    fn list_top(&self, list: FileList) -> usize {
        let page = self.body_height(LIST_BARS);
        list.top
            .min(list.cursor)
            .max((list.cursor + 1).saturating_sub(page))
    }

    /// Closes the list and puts a file's header at the top of the diff.
    fn jump_to_file(&mut self, file: usize) {
        self.diff.list = None;
        let start = self
            .diff
            .layout
            .as_ref()
            .and_then(|l| l.file_start.get(file));
        if let Some(&start) = start {
            self.diff.top = start;
            self.clamp_diff();
        }
    }

    fn list_view(&self, list: FileList, diff: &Diff) -> Vec<Line<'static>> {
        let th = &self.theme;
        let totals = plain(&render::summary(diff, th));
        let position = format!("{}/{}", list.cursor + 1, diff.files.len());
        let mut lines = vec![self.bar(
            vec![Span::styled(totals, th.title)],
            Span::styled(position, th.dim),
        )];
        let scale = ListScale::new(diff);
        let collapse = &self.diff.view.collapse;
        let files = diff.files.iter().enumerate().skip(self.list_top(list));
        lines.extend(files.take(self.body_height(LIST_BARS)).map(|(i, f)| {
            let hidden = render::can_collapse(f) && render::is_collapsed(collapse, f);
            render::file_row(f, scale, self.width, i == list.cursor, hidden, th)
        }));
        self.fill_body(&mut lines);
        lines.push(self.footer(&["↵ jump", "q back", "j/k move"]));
        lines
    }
}
