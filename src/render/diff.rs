use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use super::log::chips;
use super::text::{
    age, clean, cut, pad, pad_left, plural, split_cells, truncate, truncate_left, width, wrap,
};
use super::{Theme, clip, fit, span, spans_width, wrap_prose};
use crate::git::{Diff, DiffLine, FileDiff, Hunk, Status};

/// A file starts out collapsed when it has more changed lines than
/// `COLLAPSE_OVER`, or more text than `COLLAPSE_BYTES`: a minified file can
/// hold megabytes in a few lines, and laying those out takes seconds.
const COLLAPSE_OVER: usize = 300;
const COLLAPSE_BYTES: usize = 256 << 10;

/// File names that are collapsed whatever their size, because nobody reviews
/// them line by line.
const GENERATED: [&str; 12] = [
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "go.sum",
    "Cargo.lock",
    "composer.lock",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "flake.lock",
];

/// Line numbers are dropped when they would leave the code fewer cells than
/// this.
const MIN_CODE_WIDTH: usize = 16;

/// Hunks are laid out side by side only from this width. Each column then
/// keeps about two dozen cells of code next to a line number, and below it
/// the layout is the unified one whatever the setting.
pub const SPLIT_MIN_WIDTH: usize = 60;

/// How to lay a diff out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiffView {
    pub width: usize,
    /// Continues long lines on the next row. Without it they are cut at the
    /// right edge and `x_offset` pans across them.
    pub wrap: bool,
    pub x_offset: usize,
    pub line_numbers: bool,
    /// Lays hunks out in two columns, the old version of the file on the
    /// left and the new on the right, when the width is at least
    /// [`SPLIT_MIN_WIDTH`].
    pub side_by_side: bool,
    /// Overrides, by file name, whether a file's content is hidden. Files
    /// without an entry follow [`default_collapsed`].
    pub collapse: HashMap<String, bool>,
}

/// What a row of a diff layout shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// The commit message, and notes about a file.
    Text,
    /// A file's name and line counts.
    FileHeader,
    /// Stands for the hidden content of a file.
    Collapsed,
    HunkHeader,
    /// A line of a hunk, with its number in each version of the file that
    /// has it. Side by side, a row shows a line of each version, and these
    /// are the numbers of the two lines it shows.
    Code {
        old: Option<u32>,
        new: Option<u32>,
    },
}

/// Names a line of a file in a way that survives a reload of its diff: by
/// its number in the new version, or in the old version when the line was
/// deleted and the new one does not have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRef {
    New(u32),
    Old(u32),
}

impl RowKind {
    /// The line a code row shows. Other rows show none.
    pub fn line_ref(self) -> Option<LineRef> {
        match self {
            RowKind::Code { new: Some(n), .. } => Some(LineRef::New(n)),
            RowKind::Code { old: Some(n), .. } => Some(LineRef::Old(n)),
            _ => None,
        }
    }
}

/// One row of a diff layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub line: Line<'static>,
    /// The index of the file the row belongs to, or `None` above the first
    /// file.
    pub file: Option<usize>,
    pub kind: RowKind,
    /// Numbers the source lines of the layout. Rows wrapped from one source
    /// line share a number, so it identifies the same content after the
    /// width changes. Side by side, a row takes the number of the deleted
    /// line it shows, or of its added line when it has no deleted one, as
    /// the unified layout numbers them.
    pub seq: usize,
}

/// A diff laid out for one width.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    pub rows: Vec<DiffRow>,
    /// The row of each file's header.
    pub file_start: Vec<usize>,
    /// Set when a line continues past the right edge, which only happens
    /// without wrapping.
    pub clipped: bool,
}

impl Layout {
    /// Returns the first row whose source line number is at least `seq`, or
    /// the last row when there is none.
    pub fn row_at_seq(&self, seq: usize) -> usize {
        self.rows
            .iter()
            .position(|row| row.seq >= seq)
            .unwrap_or(self.rows.len().saturating_sub(1))
    }

    /// Returns the first code row of a file at or after a line. It returns
    /// the file's header when there is no such row, and the top for a file
    /// that does not exist.
    pub fn row_at_line(&self, file: usize, line: LineRef) -> usize {
        let Some(&start) = self.file_start.get(file) else {
            return 0;
        };
        let in_file = self.rows[start..]
            .iter()
            .take_while(|row| row.file == Some(file));
        for (i, row) in in_file.enumerate() {
            let RowKind::Code { old, new } = row.kind else {
                continue;
            };
            let found = match line {
                LineRef::New(n) => new.is_some_and(|new| new >= n),
                LineRef::Old(n) => old.is_some_and(|old| old >= n),
            };
            if found {
                return start + i;
            }
        }
        start
    }
}

/// Reports whether a file's content starts out hidden.
pub fn default_collapsed(f: &FileDiff) -> bool {
    let base = f.name().rsplit('/').next().unwrap_or_default();
    if f.added + f.deleted > COLLAPSE_OVER || GENERATED.contains(&base) {
        return true;
    }
    let size: usize = f
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .map(|line| line.text().len())
        .sum();
    size > COLLAPSE_BYTES
}

/// Reports whether a file's content is hidden, given the choices the user
/// has made by file name.
pub fn is_collapsed(overrides: &HashMap<String, bool>, f: &FileDiff) -> bool {
    overrides
        .get(f.name())
        .copied()
        .unwrap_or_else(|| default_collapsed(f))
}

/// Reports whether a file has content to hide or show.
pub fn can_collapse(f: &FileDiff) -> bool {
    !f.hunks.is_empty()
}

/// The one-line description of what a diff shows. `now` is in seconds since
/// the Unix epoch.
pub fn diff_title(commit: Option<&crate::git::Commit>, now: i64) -> String {
    match commit {
        None => "Uncommitted changes".to_owned(),
        // The author is last because it is what a narrow title can lose.
        Some(c) => format!(
            "{} · {} · {}",
            clean(&c.short),
            age(c.time, now),
            clean(&c.author)
        ),
    }
}

/// Draws a file's name and its added and deleted line counts as a bar across
/// `width` cells, in the style of the row that pins the name once the header
/// has scrolled away, so that where one file ends and the next begins shows
/// at a glance.
pub fn file_title(f: &FileDiff, width: usize, th: &Theme) -> Line<'static> {
    // One style across the whole bar, so the counts lose their colours; the
    // signs still tell them apart.
    let counts = super::plain(&Line::from(counts(f.added, f.deleted, th)));
    // The status word is kept whole; a path too long for the rest of the
    // row loses its beginning, not its file name.
    let prefix = f
        .status
        .label()
        .map(|l| format!("{l} "))
        .unwrap_or_default();
    let room = width.saturating_sub(super::width(&counts)).max(1);
    let name = clean(f.name());
    let name = truncate_left(&name, room.saturating_sub(prefix.len()).max(1));
    let title = format!("{}{counts}", pad(&format!("{prefix}{name}"), room));
    span(pad(&truncate(&title, width), width), th.sticky).into()
}

/// The "3 files +12 −3" line of a diff.
pub fn summary(d: &Diff, th: &Theme) -> Line<'static> {
    let (added, deleted) = d.stat();
    let mut spans = vec![span(plural(d.files.len(), "file"), Style::new())];
    spans.extend(counts(added, deleted, th));
    Line::from(spans)
}

/// " +12" and " −3", each only when there is something to count.
fn counts(added: usize, deleted: usize, th: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if added > 0 {
        spans.push(span(format!(" +{added}"), th.add));
    }
    if deleted > 0 {
        spans.push(span(format!(" −{deleted}"), th.del));
    }
    spans
}

/// Lays a diff out as rows no wider than `view.width`: the commit message,
/// then each file's header and hunks. Dates are shown in `tz`.
pub fn layout_diff(d: &Diff, view: &DiffView, th: &Theme, tz: &TimeZone) -> Layout {
    let mut l = Layouter {
        layout: Layout::default(),
        view,
        th,
        w: view.width.max(1),
        file: None,
        seq: 0,
    };
    if let Some(c) = &d.commit {
        for (i, line) in d.message.split('\n').enumerate() {
            let style = if i == 0 { th.bold } else { Style::new() };
            for row in wrap_prose(line, l.w) {
                l.push(RowKind::Text, span(row, style));
            }
            l.seq += 1;
        }
        l.blank();
        let who = format!("{} · {}", clean(&c.author), date(c.time, tz));
        l.note(&who, th.dim);
        for chip in chips(&c.refs, th) {
            l.note(&chip.content, chip.style);
        }
    }
    if d.files.is_empty() {
        l.note("No changes", th.dim);
        return l.layout;
    }
    for (i, f) in d.files.iter().enumerate() {
        if !l.layout.rows.is_empty() {
            l.blank();
        }
        l.file = Some(i);
        l.layout.file_start.push(l.layout.rows.len());
        l.source_line(RowKind::FileHeader, file_title(f, l.w, th));
        l.file_body(f);
    }
    l.layout
}

/// "Mon 15 Jun 2026 10:00", for a time in seconds since the Unix epoch.
fn date(time: i64, tz: &TimeZone) -> String {
    match Timestamp::from_second(time) {
        Ok(t) => t
            .to_zoned_datetime(tz.clone())
            .strftime("%a %-d %b %Y %H:%M")
            .to_string(),
        Err(_) => "date out of range".to_owned(),
    }
}

struct Layouter<'a> {
    layout: Layout,
    view: &'a DiffView,
    th: &'a Theme,
    /// The width rows are laid out for, which is never zero.
    w: usize,
    file: Option<usize>,
    seq: usize,
}

impl Layouter<'_> {
    /// Adds a row to the source line being laid out.
    fn push(&mut self, kind: RowKind, line: impl Into<Line<'static>>) {
        self.layout.rows.push(DiffRow {
            line: line.into(),
            file: self.file,
            kind,
            seq: self.seq,
        });
    }

    /// Adds a row that is a source line of its own.
    fn source_line(&mut self, kind: RowKind, line: impl Into<Line<'static>>) {
        self.push(kind, line);
        self.seq += 1;
    }

    fn blank(&mut self) {
        self.source_line(RowKind::Text, Line::default());
    }

    /// Adds one row of text that gives way with an ellipsis.
    fn note(&mut self, text: &str, style: Style) {
        self.source_line(RowKind::Text, span(truncate(text, self.w), style));
    }

    /// Adds everything under a file's header.
    fn file_body(&mut self, f: &FileDiff) {
        let dim = self.th.dim;
        let moved = matches!(f.status, Status::Renamed | Status::Copied);
        if moved {
            let from = clean(f.old_name.as_deref().unwrap_or_default());
            let from = truncate_left(&from, self.w.saturating_sub(7).max(1));
            self.note(&format!("  from {from}"), dim);
        }
        if let Some(mode) = &f.mode_change {
            self.note(&format!("  mode {}", clean(mode)), dim);
        }
        if let Some(note) = f.note {
            self.note(&format!("  {note}"), dim);
        } else if f.binary {
            self.note("  binary file", dim);
        } else if f.hunks.is_empty() {
            // The line that says where it came from, or how the mode
            // changed, is otherwise the whole story.
            if !moved && f.mode_change.is_none() {
                self.note("  no content changes", dim);
            }
        } else if is_collapsed(&self.view.collapse, f) {
            let lines = plural(f.added + f.deleted, "changed line");
            let hidden = format!("▸ {lines} hidden · enter shows");
            self.source_line(RowKind::Collapsed, span(truncate(&hidden, self.w), dim));
        } else {
            self.hunks(f);
        }
    }

    fn hunks(&mut self, f: &FileDiff) {
        // Side by side, each version of the file has a column of its own,
        // with one cell between them for the rule.
        let split = self.view.side_by_side && self.w >= SPLIT_MIN_WIDTH;
        let left = if split { (self.w - 1) / 2 } else { self.w };
        // The gutter is an optional line number, then the +/- marker and a
        // space. Line numbers are dropped when they would leave too little
        // room for the code itself.
        let mut num_w = 0;
        if self.view.line_numbers {
            let last = f.hunks.iter().map(last_line).max().unwrap_or(1).max(1);
            num_w = last.to_string().len() + 1;
            if left < num_w + 2 + MIN_CODE_WIDTH {
                num_w = 0;
            }
        }
        let gutter = |column: usize| Gutter {
            num_w,
            code_w: column.saturating_sub(num_w + 2).max(1),
        };
        let columns = Columns {
            left: gutter(left),
            left_w: left,
            right: gutter(self.w.saturating_sub(left + 1)),
        };
        for hunk in &f.hunks {
            self.hunk_header(hunk);
            let texts: Vec<_> = hunk.lines.iter().map(|line| clean(line.text())).collect();
            let mut at = Numbers {
                old: hunk.old_start,
                new: hunk.new_start,
            };
            for block in blocks(&hunk.lines) {
                match block {
                    Block::Context(i) => {
                        let side = |number| Side::context(&texts[i], number);
                        let kind = RowKind::Code {
                            old: Some(at.old),
                            new: Some(at.new),
                        };
                        if split {
                            self.pair(&columns, Some(side(at.old)), Some(side(at.new)), kind);
                        } else {
                            self.single(columns.left, &side(at.new), kind);
                        }
                        self.seq += 1;
                        at.step(true, true);
                    }
                    Block::NoNewline => {
                        let note = format!("{}no newline at end of file", " ".repeat(num_w + 2));
                        self.note(&note, self.th.dim);
                    }
                    Block::Change { del, add } => {
                        let pairs = del.len().min(add.len());
                        let changed: Vec<_> = (0..pairs)
                            .map(|k| changed_cells(&texts[del.start + k], &texts[add.start + k]))
                            .collect();
                        let sides = ChangeSides {
                            texts: &texts,
                            del,
                            add,
                            changed,
                        };
                        if split {
                            self.split_change(&columns, &sides, &mut at);
                        } else {
                            self.unified_change(columns.left, &sides, &mut at);
                        }
                    }
                }
            }
        }
    }

    /// "┄ L46 · fn main() ┄┄┄┄", filling the row.
    fn hunk_header(&mut self, hunk: &Hunk) {
        // A hunk that leaves nothing behind has no new line to name.
        let start = match hunk.new_start {
            0 => hunk.old_start,
            n => n,
        };
        let mut head = format!("┄ L{start}");
        if !hunk.section.is_empty() {
            head = format!("{head} · {}", clean(&hunk.section));
        }
        let mut head = format!("{} ", truncate(&head, self.w.saturating_sub(1)));
        head.push_str(&"┄".repeat(self.w.saturating_sub(width(&head))));
        let head = truncate(&head, self.w).into_owned();
        self.source_line(RowKind::HunkHeader, span(head, self.th.dim));
    }

    /// Lays out a run of deleted lines and the added lines after it, one
    /// above the other.
    fn unified_change(&mut self, gutter: Gutter, c: &ChangeSides<'_, '_>, at: &mut Numbers) {
        for k in 0..c.del.len() {
            let side = c.old_side(self.th, k, at.old);
            let kind = RowKind::Code {
                old: Some(at.old),
                new: None,
            };
            self.single(gutter, &side, kind);
            self.seq += 1;
            at.step(true, false);
        }
        for k in 0..c.add.len() {
            let side = c.new_side(self.th, k, at.new);
            let kind = RowKind::Code {
                old: None,
                new: Some(at.new),
            };
            self.single(gutter, &side, kind);
            self.seq += 1;
            at.step(false, true);
        }
    }

    /// Lays out a run of deleted lines and the added lines after it next to
    /// each other, the first deleted line beside the first added one.
    fn split_change(&mut self, columns: &Columns, c: &ChangeSides<'_, '_>, at: &mut Numbers) {
        // A row takes the number the unified layout gives its deleted line,
        // or its added line when it has none, so that either layout finds
        // the other's rows by number.
        let (first, dels, adds) = (self.seq, c.del.len(), c.add.len());
        for k in 0..dels.max(adds) {
            let (has_old, has_new) = (k < dels, k < adds);
            let old = has_old.then(|| c.old_side(self.th, k, at.old));
            let new = has_new.then(|| c.new_side(self.th, k, at.new));
            let kind = RowKind::Code {
                old: has_old.then_some(at.old),
                new: has_new.then_some(at.new),
            };
            self.seq = first + if has_old { k } else { dels + k };
            self.pair(columns, old, new, kind);
            at.step(has_old, has_new);
        }
        self.seq = first + dels + adds;
    }

    /// Adds the rows of one line laid out across the whole width.
    fn single(&mut self, gutter: Gutter, side: &Side<'_>, kind: RowKind) {
        for spans in self.side_rows(side, gutter) {
            self.push(kind, spans);
        }
    }

    /// Adds the rows of a line of the old version and a line of the new
    /// one, side by side. Either may be missing, and the side with fewer
    /// rows is padded with blank ones so that the next pair starts level.
    fn pair(
        &mut self,
        columns: &Columns,
        old: Option<Side<'_>>,
        new: Option<Side<'_>>,
        kind: RowKind,
    ) {
        let mut rows = |side: Option<Side<'_>>, gutter| match side {
            Some(side) => self.side_rows(&side, gutter),
            None => Vec::new(),
        };
        let (left, right) = (rows(old, columns.left), rows(new, columns.right));
        let n = left.len().max(right.len());
        let (mut left, mut right) = (left.into_iter(), right.into_iter());
        for _ in 0..n {
            let mut spans = left.next().unwrap_or_default();
            let mut used = spans_width(&spans);
            if used > columns.left_w {
                spans = clip(Line::from(spans), columns.left_w).spans;
                used = spans_width(&spans);
            }
            if used < columns.left_w {
                spans.push(Span::raw(" ".repeat(columns.left_w - used)));
            }
            spans.push(span("│", self.th.dim));
            spans.extend(right.next().unwrap_or_default());
            self.push(kind, spans);
        }
    }

    /// Lays out one line of code in a column: its gutter, then its text
    /// wrapped or cut to the column, with the part that changed in a style
    /// of its own.
    fn side_rows(&mut self, side: &Side<'_>, gutter: Gutter) -> Vec<Vec<Span<'static>>> {
        let dim = self.th.dim;
        let Gutter { num_w, code_w } = gutter;
        let mut first = Vec::new();
        if num_w > 0 {
            let number = pad_left(&side.number.to_string(), num_w - 1);
            first.push(span(format!("{number} "), dim));
        }
        first.push(span(side.mark, side.style));
        if !self.view.wrap {
            let off = self.view.x_offset;
            let shown = cut(side.text, off, code_w);
            first.extend(side.spans(&shown, off));
            self.layout.clipped |= width(side.text) > off + code_w;
            return vec![first];
        }
        let mut rows = vec![first];
        let mut col = 0;
        let parts = wrap(side.text, code_w, code_w.saturating_sub(2), false);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                let indent = " ".repeat(num_w + 2);
                rows.push(vec![span(format!("{indent}↪ "), dim)]);
            }
            if let Some(row) = rows.last_mut() {
                row.extend(side.spans(part, col));
            }
            col += width(part);
        }
        rows
    }
}

/// The highest line number a hunk can reach on either side.
fn last_line(hunk: &Hunk) -> u32 {
    let lines = u32::try_from(hunk.lines.len()).unwrap_or(u32::MAX);
    hunk.old_start.max(hunk.new_start).saturating_add(lines)
}

/// Where the parts of a line of code go in a column.
#[derive(Debug, Clone, Copy)]
struct Gutter {
    /// The cells of the line number and the space after it, or 0 without
    /// line numbers.
    num_w: usize,
    /// The cells left for the text after the marker.
    code_w: usize,
}

/// The two columns of a hunk laid out side by side.
struct Columns {
    left: Gutter,
    /// The cells of the left column, which the rule follows.
    left_w: usize,
    right: Gutter,
}

/// The numbers the next line of a hunk has in each version of the file.
struct Numbers {
    old: u32,
    new: u32,
}

impl Numbers {
    /// Moves past a line that is in the old version, the new one, or both.
    fn step(&mut self, old: bool, new: bool) {
        self.old = self.old.saturating_add(u32::from(old));
        self.new = self.new.saturating_add(u32::from(new));
    }
}

/// A stretch of a hunk that is laid out as a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    /// A line both versions have, by its index in the hunk.
    Context(usize),
    /// The note that the line before has no newline at its end.
    NoNewline,
    /// A run of deleted lines and the run of added lines right after it,
    /// as ranges of the hunk's lines. Either run may be empty.
    Change {
        del: Range<usize>,
        add: Range<usize>,
    },
}

/// Splits the lines of a hunk into blocks. The no-newline note ends a run,
/// so deleted lines before it are not paired with added lines after it.
fn blocks(lines: &[DiffLine]) -> Vec<Block> {
    let is_del = |line: &&DiffLine| matches!(line, DiffLine::Del(_));
    let is_add = |line: &&DiffLine| matches!(line, DiffLine::Add(_));
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        match line {
            DiffLine::Context(_) => {
                out.push(Block::Context(i));
                i += 1;
            }
            DiffLine::NoNewline => {
                out.push(Block::NoNewline);
                i += 1;
            }
            DiffLine::Del(_) | DiffLine::Add(_) => {
                let mid = i + lines[i..].iter().take_while(is_del).count();
                let end = mid + lines[mid..].iter().take_while(is_add).count();
                out.push(Block::Change {
                    del: i..mid,
                    add: mid..end,
                });
                i = end;
            }
        }
    }
    out
}

/// A line as one version of the file shows it.
struct Side<'t> {
    /// The cleaned text of the line.
    text: &'t str,
    number: u32,
    /// "- ", "+ " or two spaces.
    mark: &'static str,
    style: Style,
    /// The style of the changed part.
    emph: Style,
    /// The cells of the text that differ from the line it is paired with.
    changed: Option<Range<usize>>,
}

impl<'t> Side<'t> {
    fn context(text: &'t str, number: u32) -> Self {
        Self {
            text,
            number,
            mark: "  ",
            style: Style::new(),
            emph: Style::new(),
            changed: None,
        }
    }

    /// Styles a piece of the line that starts `start` cells into it, which
    /// is a wrapped row or what panning leaves in view.
    fn spans(&self, piece: &str, start: usize) -> Vec<Span<'static>> {
        let parts = match &self.changed {
            Some(changed) => split_cells(piece, start, changed.clone()),
            None => [piece, "", ""],
        };
        let styles = [self.style, self.emph, self.style];
        let parts = parts.into_iter().zip(styles);
        parts
            .filter(|(text, _)| !text.is_empty())
            .map(|(text, style)| span(text, style))
            .collect()
    }
}

/// A run of deleted lines and the added lines after it, with what changed
/// within each pair of them.
struct ChangeSides<'a, 't> {
    /// The cleaned text of every line of the hunk.
    texts: &'a [Cow<'t, str>],
    del: Range<usize>,
    add: Range<usize>,
    /// For the first deleted line with the first added one, and so on, the
    /// cells of each that changed, when they are alike enough to show it.
    changed: Vec<Option<(Range<usize>, Range<usize>)>>,
}

impl ChangeSides<'_, '_> {
    /// The `k`th deleted line.
    fn old_side(&self, th: &Theme, k: usize, number: u32) -> Side<'_> {
        let changed = self.changed.get(k).and_then(Option::as_ref);
        Side {
            text: &self.texts[self.del.start + k],
            number,
            mark: "- ",
            style: th.del,
            emph: th.del_emph,
            changed: changed
                .map(|(old, _)| old.clone())
                .filter(|r| !r.is_empty()),
        }
    }

    /// The `k`th added line.
    fn new_side(&self, th: &Theme, k: usize, number: u32) -> Side<'_> {
        let changed = self.changed.get(k).and_then(Option::as_ref);
        Side {
            text: &self.texts[self.add.start + k],
            number,
            mark: "+ ",
            style: th.add,
            emph: th.add_emph,
            changed: changed
                .map(|(_, new)| new.clone())
                .filter(|r| !r.is_empty()),
        }
    }
}

/// Finds the part of each of two lines that differs from the other, in
/// cells: what lies between their longest common beginning and their
/// longest common end, counted in tokens and not overlapping. Lines with too
/// little in common to read as one line edited have no such part: what they
/// share, whitespace aside, must be at least half of the shorter of them.
pub(super) fn changed_cells(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let (a, b) = (tokens(old), tokens(new));
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - prefix;
    let both_ends = a.iter().rev().zip(b.iter().rev()).take(room);
    let suffix = both_ends.take_while(|(x, y)| x == y).count();
    let common = solid_width(&a[..prefix]) + solid_width(&a[a.len() - suffix..]);
    if common == 0 || common * 2 < solid_width(&a).min(solid_width(&b)) {
        return None;
    }
    let range = |t: &[&str]| {
        let start = tokens_width(&t[..prefix]);
        start..start + tokens_width(&t[prefix..t.len() - suffix])
    };
    Some((range(&a), range(&b)))
}

/// Splits text into the tokens lines are compared by: a run of letters,
/// digits and underscores is one token, and any other cluster is a token of
/// its own.
fn tokens(s: &str) -> Vec<&str> {
    let is_word = |cluster: &str| {
        let first = cluster.chars().next().unwrap_or(' ');
        first.is_alphanumeric() || first == '_'
    };
    let mut out = Vec::new();
    let mut word: Option<usize> = None;
    for (pos, cluster) in s.grapheme_indices(true) {
        if is_word(cluster) {
            word.get_or_insert(pos);
            continue;
        }
        if let Some(start) = word.take() {
            out.push(&s[start..pos]);
        }
        out.push(cluster);
    }
    if let Some(start) = word {
        out.push(&s[start..]);
    }
    out
}

fn tokens_width(tokens: &[&str]) -> usize {
    tokens.iter().map(|t| width(t)).sum()
}

/// The cells of tokens that are not whitespace.
fn solid_width(tokens: &[&str]) -> usize {
    let solid = tokens
        .iter()
        .filter(|t| !t.chars().all(char::is_whitespace));
    solid.map(|t| width(t)).sum()
}

/// What the rows of a list of files share, so that their bars are drawn to
/// one scale and their counts line up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListScale {
    /// The most lines any one file changed.
    largest: usize,
    /// The cells of the widest counts.
    counts: usize,
    /// The cells of the longest path. The counts follow it and not the
    /// right edge of the window, so that in a wide window they stay next to
    /// the names they belong to.
    names: usize,
}

impl ListScale {
    pub fn new(d: &Diff) -> Self {
        let th = Theme::plain();
        let mut scale = Self::default();
        for f in &d.files {
            scale.largest = scale.largest.max(f.added + f.deleted);
            scale.counts = scale.counts.max(spans_width(&list_counts(f, &th)));
            scale.names = scale.names.max(width(&clean(f.name())));
        }
        scale
    }
}

/// The list of files shows a bar for each from this width.
const LIST_BAR_FROM: usize = 72;
/// The most cells a file's bar takes.
const LIST_BAR: usize = 10;

/// Draws a file as a row of the list of files: the cursor's marker, what
/// happened to the file, its path, and its counts, with a bar like `git
/// diff --stat` has when the window is at least 72 cells wide. Every row of
/// a list is as wide as its longest needs, and at most `width`. A file whose
/// content the diff hides is dim.
pub fn file_row(
    f: &FileDiff,
    scale: ListScale,
    width: usize,
    selected: bool,
    hidden: bool,
    th: &Theme,
) -> Line<'static> {
    let marker = if selected { "▸ " } else { "  " };
    let (status, status_style) = match f.status {
        Status::Modified => (" ", Style::new()),
        Status::Added => ("+", th.add),
        Status::Deleted => ("−", th.del),
        Status::Renamed | Status::Copied => ("→", Style::new()),
    };
    let counts = list_counts(f, th);
    let counts_w = spans_width(&counts);
    let mut right = vec![span(
        " ".repeat(scale.counts.saturating_sub(counts_w)),
        Style::new(),
    )];
    if width >= LIST_BAR_FROM {
        let (plus, minus) = bar(f.added, f.deleted, scale.largest);
        right.splice(
            0..0,
            [
                span(" ", Style::new()),
                span("+".repeat(plus), th.add),
                span("-".repeat(minus), th.del),
                span(" ".repeat(LIST_BAR - plus - minus), Style::new()),
            ],
        );
    }
    right.extend(counts);
    // The marker and the status take four cells, and the path what the
    // counts leave of the rest, up to the longest path of the list. A path
    // too long for it loses its beginning.
    let room = width
        .saturating_sub(4 + spans_width(&right).max(scale.counts))
        .clamp(1, scale.names.max(1));
    let path = truncate_left(&clean(f.name()), room).into_owned();
    let mut spans = vec![
        span(marker, Style::new()),
        span(status, status_style),
        span(" ", Style::new()),
        span(pad(&path, room), Style::new()),
    ];
    spans.extend(right);
    let spans = fit(spans, width);
    let whole = |style| {
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        Line::from(span(text, style))
    };
    if selected {
        whole(th.selected)
    } else if hidden {
        whole(th.dim)
    } else {
        Line::from(spans)
    }
}

/// A file's counts in the list: as in its header, or "binary".
fn list_counts(f: &FileDiff, th: &Theme) -> Vec<Span<'static>> {
    if f.binary {
        vec![span(" binary", th.dim)]
    } else {
        counts(f.added, f.deleted, th)
    }
}

/// The cells of added and of deleted lines in a file's bar: its changed
/// lines scaled to those of the largest file, and at least one cell when it
/// changed any.
pub(super) fn bar(added: usize, deleted: usize, largest: usize) -> (usize, usize) {
    let changed = added + deleted;
    if changed == 0 || largest == 0 {
        return (0, 0);
    }
    let cells = ((changed * LIST_BAR + largest / 2) / largest).clamp(1, LIST_BAR);
    let mut plus = (cells * added + changed / 2) / changed;
    // Each kind of change that happened keeps a cell while there are two.
    if added > 0 && plus == 0 {
        plus = 1;
    }
    if deleted > 0 && plus == cells && cells > 1 {
        plus -= 1;
    }
    (plus, cells - plus)
}
