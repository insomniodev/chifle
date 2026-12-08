use ratatui::style::{Color, Modifier, Style};

/// The styles of everything chifle draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// The bar at the top of a screen.
    pub title: Style,
    /// The program name.
    pub accent: Style,
    /// Secondary text: ages, hints, hunk headers.
    pub dim: Style,
    pub bold: Style,
    /// The row under the cursor.
    pub selected: Style,
    /// The date that heads a group of commits in the log.
    pub group: Style,
    /// A file's name in a diff: its header, and the row that pins it.
    pub sticky: Style,
    /// The totals of a diff in the row that pins a file's name, coloured
    /// apart from the file headers they sit above.
    pub summary: Style,
    pub hash: Style,
    /// The checked-out branch.
    pub head: Style,
    pub branch: Style,
    pub remote: Style,
    pub tag: Style,
    /// The uncommitted-changes marker.
    pub dirty: Style,
    pub add: Style,
    pub del: Style,
    /// The part of an added or deleted line that differs from the line it
    /// replaced or was replaced by.
    pub add_emph: Style,
    pub del_emph: Style,
    pub error: Style,
}

impl Theme {
    /// A theme that applies no styling at all.
    pub fn plain() -> Self {
        let s = Style::new();
        Self {
            title: s,
            accent: s,
            dim: s,
            bold: s,
            selected: s,
            group: s,
            sticky: s,
            summary: s,
            hash: s,
            head: s,
            branch: s,
            remote: s,
            tag: s,
            dirty: s,
            add: s,
            del: s,
            add_emph: s,
            del_emph: s,
            error: s,
        }
    }
}

/// The default theme uses only the terminal's sixteen base colours and text
/// attributes, so it follows the user's colour scheme on light and dark
/// backgrounds alike and needs no detection of either.
impl Default for Theme {
    fn default() -> Self {
        let s = Style::new();
        let bold = s.add_modifier(Modifier::BOLD);
        let reversed = s.add_modifier(Modifier::REVERSED);
        Self {
            title: bold,
            accent: bold.fg(Color::Cyan),
            dim: s.add_modifier(Modifier::DIM),
            bold,
            selected: reversed,
            group: bold,
            sticky: reversed,
            // Reversed, the colour is the background and the text takes the
            // terminal's own background colour, so it reads on any scheme.
            // Blue is the one base colour that means nothing else here.
            summary: reversed.fg(Color::Blue),
            hash: s.fg(Color::Yellow),
            head: bold.fg(Color::Green),
            branch: s.fg(Color::Green),
            remote: s.fg(Color::Magenta),
            tag: s.fg(Color::Yellow),
            dirty: s.fg(Color::Yellow),
            add: s.fg(Color::Green),
            del: s.fg(Color::Red),
            add_emph: reversed.fg(Color::Green),
            del_emph: reversed.fg(Color::Red),
            error: s.fg(Color::Red),
        }
    }
}
