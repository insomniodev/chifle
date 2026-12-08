use std::ffi::OsString;
use std::fs;

use super::log::{RECORD_FORMAT, parse_record};
use super::{Commit, Error, Repo, path_from_bytes, run};

/// The set of changes in one commit, or in the work tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diff {
    /// `None` for uncommitted changes.
    pub commit: Option<Commit>,
    /// The full commit message, without trailing newlines.
    pub message: String,
    pub files: Vec<FileDiff>,
}

impl Diff {
    /// Sums the added and deleted lines over all files.
    pub fn stat(&self) -> (usize, usize) {
        self.files
            .iter()
            .fold((0, 0), |(a, d), f| (a + f.added, d + f.deleted))
    }
}

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
}

impl Status {
    /// The word shown in front of a file that was not simply modified.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Status::Modified => None,
            Status::Added => Some("new"),
            Status::Deleted => Some("deleted"),
            Status::Renamed => Some("renamed"),
            Status::Copied => Some("copied"),
        }
    }
}

/// The change to one file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileDiff {
    /// `None` for a file that was added.
    pub old_name: Option<String>,
    /// `None` for a file that was deleted.
    pub new_name: Option<String>,
    pub status: Status,
    pub binary: bool,
    /// Set when the file's mode changed, as in `100644 → 100755`.
    pub mode_change: Option<String>,
    /// Explains why a file has no content to show, when that is not simply
    /// because it is binary or unchanged.
    pub note: Option<&'static str>,
    pub added: usize,
    pub deleted: usize,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// The path to show for the file: where it is now, or where it was if it
    /// has been deleted.
    pub fn name(&self) -> &str {
        let (first, second) = match self.status {
            Status::Deleted => (&self.old_name, &self.new_name),
            _ => (&self.new_name, &self.old_name),
        };
        first.as_deref().or(second.as_deref()).unwrap_or_default()
    }
}

/// One contiguous block of changed lines with its context.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    /// The text git prints after the hunk range, usually the enclosing
    /// function.
    pub section: String,
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk, without its leading marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Context(String),
    Add(String),
    Del(String),
    /// Marks that the line before it has no trailing newline.
    NoNewline,
}

impl DiffLine {
    /// The text of the line. The no-newline marker has none.
    pub fn text(&self) -> &str {
        match self {
            DiffLine::Context(t) | DiffLine::Add(t) | DiffLine::Del(t) => t,
            DiffLine::NoNewline => "",
        }
    }
}

/// Limits on reading untracked files, which git does not diff for us.
const MAX_UNTRACKED_SIZE: u64 = 1 << 20;
const MAX_UNTRACKED_FILES: usize = 200;
/// How far into a file git itself looks for a NUL to call it binary.
const BINARY_SNIFF: usize = 8000;

/// The options that make patch output independent of the user's
/// configuration.
fn patch_args(context: u32) -> [String; 9] {
    [
        "--no-color",
        "--no-ext-diff",
        "--no-relative",
        "--submodule=short",
        "--ignore-submodules=none",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-M",
        &format!("-U{context}"),
    ]
    .map(str::to_owned)
}

impl Repo {
    /// Returns the changes a commit made, with `context` unchanged lines
    /// around each and limited to `paths` when there are any. A merge is
    /// compared with its first parent.
    pub fn show(&self, hash: &str, context: u32, paths: &[OsString]) -> Result<Diff, Error> {
        let show = || {
            let mut cmd = self.command("show");
            cmd.args(["--no-show-signature", "--decorate=full", "--encoding=UTF-8"])
                .arg(format!("--format={RECORD_FORMAT}%B%x00"));
            cmd
        };
        let mut cmd = show();
        cmd.args(["--diff-merges=first-parent", "--patch"])
            .args(patch_args(context))
            .args(["--end-of-options", hash, "--"])
            .args(paths);
        let mut out = run("show", cmd)?;
        if out.is_empty() {
            // git prints nothing at all for a commit that does not touch the
            // paths, which the log can still list: with --follow, or a merge.
            let mut cmd = show();
            cmd.args(["--no-patch", "--end-of-options", hash, "--"]);
            out = run("show", cmd)?;
        }

        let unexpected = || Error::new("show", format_args!("{hash}: unexpected output"));
        let end = out.iter().position(|&b| b == 0).ok_or_else(unexpected)?;
        let mut commit = parse_record(&out[..end]).map_err(|_| unexpected())?;
        // The record's last field is the whole message here; its first line
        // is the subject.
        let message = commit.subject.trim_end_matches('\n').to_owned();
        commit.subject = message.lines().next().unwrap_or_default().to_owned();
        Ok(Diff {
            commit: Some(commit),
            message,
            files: parse_patch(&out[end + 1..]),
        })
    }

    /// Returns the staged and unstaged changes to tracked files against
    /// HEAD, followed by untracked files as additions.
    pub fn uncommitted(&self, context: u32, paths: &[OsString]) -> Result<Diff, Error> {
        let Some(top) = &self.top else {
            return Ok(Diff::default());
        };
        let base = if self.has_commits() {
            "HEAD".to_owned()
        } else {
            // No commits yet: everything staged is new, so compare with the
            // empty tree.
            let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
            let out = self.output("hash-object", ["-t", "tree", null])?;
            String::from_utf8_lossy(out.trim_ascii()).into_owned()
        };
        // Not `git diff`, which refreshes the index on disk whatever it is
        // told about locks.
        let mut cmd = self.command("diff-index");
        cmd.arg("--patch")
            .args(patch_args(context))
            .args([base.as_str(), "--"])
            .args(paths);
        let mut files = parse_patch(&run("diff-index", cmd)?);

        let untracked = self.status(paths)?.into_iter().filter(|e| e.untracked);
        for (i, entry) in untracked.enumerate() {
            let mut file = FileDiff {
                new_name: Some(String::from_utf8_lossy(&entry.path).into_owned()),
                status: Status::Added,
                ..FileDiff::default()
            };
            if i < MAX_UNTRACKED_FILES {
                read_untracked(&mut file, &top.join(path_from_bytes(&entry.path)));
            } else {
                file.note = Some("untracked, not loaded");
            }
            files.push(file);
        }
        Ok(Diff {
            files,
            ..Diff::default()
        })
    }
}

/// Fills `file` with the content of an untracked file as one hunk of added
/// lines.
fn read_untracked(file: &mut FileDiff, path: &std::path::Path) {
    let data = match fs::symlink_metadata(path) {
        Err(_) => Err("untracked, unreadable"),
        Ok(meta) if !meta.is_file() => Err("untracked, not a regular file"),
        Ok(meta) if meta.len() > MAX_UNTRACKED_SIZE => Err("untracked, too large to show"),
        Ok(_) => fs::read(path).map_err(|_| "untracked, unreadable"),
    };
    let data = match data {
        Ok(data) => data,
        Err(note) => {
            file.note = Some(note);
            return;
        }
    };
    if data.is_empty() {
        return;
    }
    if data[..data.len().min(BINARY_SNIFF)].contains(&0) {
        file.binary = true;
        return;
    }
    let text = data.strip_suffix(b"\n");
    let mut lines: Vec<DiffLine> = text
        .unwrap_or(&data)
        .split(|&b| b == b'\n')
        .map(|line| DiffLine::Add(String::from_utf8_lossy(line).into_owned()))
        .collect();
    file.added = lines.len();
    if text.is_none() {
        lines.push(DiffLine::NoNewline);
    }
    file.hunks = vec![Hunk {
        new_start: 1,
        lines,
        ..Hunk::default()
    }];
}

/// Reads unified diff text as git prints it with `a/` and `b/` prefixes. It
/// keeps what it understands and skips the rest, so unexpected input yields
/// fewer files or lines, never an error. The line counts in a hunk header
/// are trusted to say where the hunk ends.
pub fn parse_patch(patch: &[u8]) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    // Lines the hunk being read still expects on each side.
    let (mut old_left, mut new_left) = (0u32, 0u32);

    let patch = patch.strip_suffix(b"\n").unwrap_or(patch);
    if patch.is_empty() {
        return files;
    }
    for line in patch.split(|&b| b == b'\n') {
        if let Some(header) = line.strip_prefix(b"diff --git ")
            && old_left == 0
            && new_left == 0
        {
            let (old_name, new_name) = parse_diff_header(header);
            files.push(FileDiff {
                old_name,
                new_name,
                ..FileDiff::default()
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };

        if old_left > 0 || new_left > 0 {
            let Some(hunk) = file.hunks.last_mut() else {
                (old_left, new_left) = (0, 0);
                continue;
            };
            let body = || String::from_utf8_lossy(line.get(1..).unwrap_or_default()).into_owned();
            hunk.lines.push(match line.first() {
                Some(b'+') => {
                    new_left = new_left.saturating_sub(1);
                    file.added += 1;
                    DiffLine::Add(body())
                }
                Some(b'-') => {
                    old_left = old_left.saturating_sub(1);
                    file.deleted += 1;
                    DiffLine::Del(body())
                }
                Some(b'\\') => DiffLine::NoNewline,
                // Context, which includes a blank line whose single space
                // was stripped on the way here.
                _ => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                    DiffLine::Context(body())
                }
            });
            continue;
        }

        let rest = |prefix: &str| line.strip_prefix(prefix.as_bytes());
        if line.starts_with(b"@@ ") {
            if let Some((hunk, old_n, new_n)) = parse_hunk_header(line) {
                file.hunks.push(hunk);
                (old_left, new_left) = (old_n, new_n);
            }
        } else if line.starts_with(b"\\") {
            // "\ No newline at end of file" after the last counted line.
            if let Some(hunk) = file.hunks.last_mut() {
                hunk.lines.push(DiffLine::NoNewline);
            }
        } else if rest("new file mode ").is_some() {
            file.status = Status::Added;
            file.old_name = None;
        } else if rest("deleted file mode ").is_some() {
            file.status = Status::Deleted;
            file.new_name = None;
        } else if let Some(mode) = rest("old mode ") {
            file.mode_change = Some(lossy(mode));
        } else if let Some(mode) = rest("new mode ") {
            let old = file.mode_change.take().unwrap_or_default();
            file.mode_change = Some(format!("{old} → {}", lossy(mode)));
        } else if let Some(name) = rest("rename from ") {
            file.status = Status::Renamed;
            file.old_name = Some(unquote_name(name));
        } else if let Some(name) = rest("rename to ") {
            file.status = Status::Renamed;
            file.new_name = Some(unquote_name(name));
        } else if let Some(name) = rest("copy from ") {
            file.status = Status::Copied;
            file.old_name = Some(unquote_name(name));
        } else if let Some(name) = rest("copy to ") {
            file.status = Status::Copied;
            file.new_name = Some(unquote_name(name));
        } else if let Some(side) = rest("--- ") {
            if let Some(name) = patch_side_name(side, "a/") {
                file.old_name = Some(name);
            }
        } else if let Some(side) = rest("+++ ") {
            if let Some(name) = patch_side_name(side, "b/") {
                file.new_name = Some(name);
            }
        } else if line.starts_with(b"Binary files ") || line == b"GIT binary patch" {
            file.binary = true;
        }
    }
    files
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Reads `@@ -l[,n] +l[,n] @@[ section]` and returns the hunk with the old
/// and new line counts.
fn parse_hunk_header(line: &[u8]) -> Option<(Hunk, u32, u32)> {
    let line = String::from_utf8_lossy(line);
    let (ranges, section) = line.strip_prefix("@@ ")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(' ')?;
    let (old_start, old_n) = parse_range(old.strip_prefix('-')?)?;
    let (new_start, new_n) = parse_range(new.strip_prefix('+')?)?;
    let hunk = Hunk {
        old_start,
        new_start,
        section: section.trim().to_owned(),
        lines: Vec::new(),
    };
    Some((hunk, old_n, new_n))
}

/// Reads `start[,count]`. A range without a count is one line long.
fn parse_range(range: &str) -> Option<(u32, u32)> {
    match range.split_once(',') {
        Some((start, n)) => Some((start.parse().ok()?, n.parse().ok()?)),
        None => Some((range.parse().ok()?, 1)),
    }
}

/// Reads the path from a `--- ` or `+++ ` line. `/dev/null` names no file.
fn patch_side_name(side: &[u8], prefix: &str) -> Option<String> {
    // git appends a tab when the name contains whitespace.
    let side = side.strip_suffix(b"\t").unwrap_or(side);
    if side == b"/dev/null" {
        return None;
    }
    let name = unquote_name(side);
    Some(name.strip_prefix(prefix).unwrap_or(&name).to_owned())
}

/// Reads the two paths of a `diff --git a/x b/y` line. The line is ambiguous
/// when unquoted names contain spaces, so it is only a fallback: later lines
/// of the file header override it.
fn parse_diff_header(rest: &[u8]) -> (Option<String>, Option<String>) {
    let strip = |name: String, prefix: &str| match name.strip_prefix(prefix) {
        Some(stripped) => stripped.to_owned(),
        None => name,
    };
    let pair = |old: &[u8], new: &[u8]| {
        let (old, new) = (
            strip(unquote_name(old), "a/"),
            strip(unquote_name(new), "b/"),
        );
        (Some(old), Some(new))
    };

    if rest.starts_with(b"\"") {
        let Some(end) = quoted_len(rest) else {
            return (None, None);
        };
        let new = &rest[end..];
        return pair(&rest[..end], new.strip_prefix(b" ").unwrap_or(new));
    }
    // For an unrenamed file the line is "a/P b/P", which splits in the
    // middle whatever P contains.
    if rest.len() >= 7 && rest.len() % 2 == 1 {
        let (old, new) = (&rest[..rest.len() / 2], &rest[rest.len() / 2 + 1..]);
        if rest[rest.len() / 2] == b' '
            && old.starts_with(b"a/")
            && new.starts_with(b"b/")
            && old[2..] == new[2..]
        {
            return pair(old, new);
        }
    }
    for separator in [&b" b/"[..], b" \"b/"] {
        if let Some(i) = find(rest, separator) {
            return pair(&rest[..i], &rest[i + 1..]);
        }
    }
    (None, None)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The length of the quoted string `s` starts with, quotes included.
fn quoted_len(s: &[u8]) -> Option<usize> {
    let mut escaped = false;
    for (i, &b) in s.iter().enumerate().skip(1) {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Undoes git's C-style quoting of unusual path names. A name that is not
/// quoted, or not quoted properly, is taken as it stands.
fn unquote_name(name: &[u8]) -> String {
    lossy(&unquote(name).unwrap_or_else(|| name.to_vec()))
}

fn unquote(name: &[u8]) -> Option<Vec<u8>> {
    let inner = name.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.iter().copied();
    while let Some(b) = bytes.next() {
        if b == b'"' {
            return None; // a quote in the middle: not one quoted string
        }
        if b != b'\\' {
            out.push(b);
            continue;
        }
        out.push(match bytes.next()? {
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            b'"' => b'"',
            b'\\' => b'\\',
            first @ b'0'..=b'3' => {
                let mut value = u32::from(first - b'0');
                for _ in 0..2 {
                    match bytes.next()? {
                        digit @ b'0'..=b'7' => value = value * 8 + u32::from(digit - b'0'),
                        _ => return None,
                    }
                }
                u8::try_from(value).ok()?
            }
            _ => return None,
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests;
