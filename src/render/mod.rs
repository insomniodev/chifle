//! Turns commits and diffs into rows of styled text that fit a given
//! terminal width. Nothing here does I/O or knows about keys: rows are plain
//! ratatui [`Line`]s, which are data.

mod diff;
mod log;
mod text;
mod theme;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

pub use diff::{
    DiffRow, DiffView, Layout, LineRef, ListScale, RowKind, SPLIT_MIN_WIDTH, can_collapse,
    default_collapsed, diff_title, file_row, file_title, is_collapsed, layout_diff, summary,
};
pub use log::{Calendar, DateGroup, dirty_row, group_row, log_row};
pub use text::{age, clean, pad, trim_last, truncate, truncate_left, width, wrap_prose};
pub use theme::Theme;

/// The text of a row without its styling.
pub fn plain(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// The number of terminal cells a row occupies.
pub fn line_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|span| width(&span.content)).sum()
}

/// Cuts a row off at `w` cells. This is the blunt tool for the frame around
/// a screen; rows that expect to be shortened say so with an ellipsis before
/// they get here.
pub fn clip(mut line: Line<'static>, w: usize) -> Line<'static> {
    let mut room = w;
    for span in &mut line.spans {
        let fits = text::prefix(&span.content, room);
        if fits.len() < span.content.len() {
            span.content = fits.to_owned().into();
            room = 0; // nothing to the right of a cut may show
        } else {
            room -= width(&span.content);
        }
    }
    line.spans.retain(|span| !span.content.is_empty());
    line
}

fn span(text: impl Into<String>, style: Style) -> Span<'static> {
    Span::styled(text.into(), style)
}

/// Shortens spans so that together they take at most `w` cells. Those on the
/// right give way first.
pub fn fit(mut spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let mut room = w;
    for span in &mut spans {
        if width(&span.content) > room {
            span.content = truncate(&span.content, room).into_owned().into();
        }
        room -= width(&span.content).min(room);
    }
    spans.retain(|span| !span.content.is_empty());
    spans
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| width(&span.content)).sum()
}

#[cfg(test)]
mod tests;
