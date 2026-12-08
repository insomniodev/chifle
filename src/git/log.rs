use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use super::{Error, Repo, run};

/// One entry of the log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    /// The committer date in seconds since the Unix epoch, which is what the
    /// log is ordered by.
    pub time: i64,
    pub parents: usize,
    pub refs: Vec<Ref>,
}

impl Commit {
    pub fn is_merge(&self) -> bool {
        self.parents > 1
    }
}

/// What kind of name points at a commit, in the order chifle shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefKind {
    /// The checked-out branch, or HEAD itself when detached.
    Head,
    /// A local branch.
    Branch,
    Tag,
    /// A remote-tracking branch.
    Remote,
    /// Anything without a display of its own, such as the stash.
    Other,
}

/// A branch, tag or other name that points at a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub name: String,
    pub kind: RefKind,
}

impl Ref {
    pub fn new(kind: RefKind, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }
}

/// How much a commit changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stat {
    /// Files changed, binary files included.
    pub files: usize,
    pub added: usize,
    pub deleted: usize,
}

const FIELD_SEP: u8 = 0x1f;

/// The fields of a log record. The author and what follows the format, a
/// subject or a message, are free text and come last: a separator smuggled
/// into them cannot shift the fields git itself fills in.
pub(super) const RECORD_FORMAT: &str = "%H%x1f%h%x1f%ct%x1f%P%x1f%D%x1f%an%x1f";

/// What one read of the log produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub commits: Vec<Commit>,
    pub tail: Tail,
}

/// What comes after the commits of a [`Batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tail {
    /// The log goes on.
    More,
    /// These were the last commits.
    Done,
    /// The log ended here, and not because it was complete.
    Failed(Error),
}

/// Commits read from a running `git log`, a batch at a time. git blocks on
/// its pipe until the next batch is asked for, so a long history costs
/// nothing until it is scrolled into. Dropping the stream stops git.
#[derive(Debug)]
pub struct LogStream {
    reader: BufReader<ChildStdout>,
    process: Arc<Process>,
    /// How the stream ended, once it has.
    end: Option<Result<(), Error>>,
}

/// Stops the git process behind a [`LogStream`] from another thread, which
/// also ends a read that is waiting on it.
#[derive(Debug, Clone)]
pub struct LogStopper(Arc<Process>);

impl LogStopper {
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        self.0.kill();
    }
}

#[derive(Debug)]
struct Process {
    child: Mutex<Child>,
    /// Collects what git prints about a failure, off the reading thread so a
    /// chatty git cannot fill the pipe and stall.
    stderr: Mutex<Option<JoinHandle<Vec<u8>>>>,
    /// Set by [`LogStopper::stop`]. Commits git printed before it was killed
    /// may still sit in the pipe or the stream's buffer, and are not read.
    stopped: AtomicBool,
}

impl Process {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn kill(&self) {
        // Killing a process that has already been reaped is not an error.
        let _ = lock(&self.child).kill();
    }

    /// Reaps the process and reports how it ended.
    fn wait(&self) -> Result<(), Error> {
        let status = lock(&self.child).wait().map_err(|e| Error::new("log", e))?;
        let stderr = lock(&self.stderr)
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        if status.success() {
            Ok(())
        } else {
            Err(Error::failed("log", status, &stderr))
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Repo {
    /// Starts `git log` with `args`, which may hold revisions, a `--`
    /// followed by paths, and options that filter commits such as `--author`
    /// or `-n`. Options that change what git prints are not supported.
    pub fn log(&self, args: &[OsString]) -> Result<LogStream, Error> {
        let (revs, paths) = split_args(args);
        let mut cmd = self.command("log");
        cmd.arg("--no-color")
            .args(revs)
            // After the caller's arguments, so these win over any format
            // they set.
            .args(["--decorate=full", "--no-show-signature"])
            .args(["--encoding=UTF-8", "-z"])
            .arg(format!("--format={RECORD_FORMAT}%s"))
            .arg("--")
            .args(paths)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| Error::new("log", e))?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let stderr = thread::spawn(move || {
            let mut said = Vec::new();
            let _ = stderr.read_to_end(&mut said);
            said
        });
        Ok(LogStream {
            reader: BufReader::with_capacity(64 << 10, stdout),
            process: Arc::new(Process {
                child: Mutex::new(child),
                stderr: Mutex::new(Some(stderr)),
                stopped: AtomicBool::new(false),
            }),
            end: None,
        })
    }
}

/// What `git show` prints before the changes of each commit in
/// [`Repo::stats`]: a byte no file count starts with, then the full hash.
const STAT_HEADER: &str = "%x1f%H";

impl Repo {
    /// Returns how much each of the commits `hashes` changed, limited to
    /// `paths` when there are any. A merge is compared with its first
    /// parent, as in [`Repo::show`], and a root commit with nothing. The
    /// answer pairs each hash with its numbers, in the order git printed
    /// them; a commit that changed nothing under `paths` may be missing.
    ///
    /// One git process measures the whole list. The options are those of
    /// the diff screen's patches that bear on which files and lines count,
    /// so the sizes agree with the diffs.
    pub fn stats(
        &self,
        hashes: &[String],
        paths: &[OsString],
    ) -> Result<Vec<(String, Stat)>, Error> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let mut cmd = self.command("show");
        cmd.args(["--no-color", "--no-show-signature", "--no-notes"])
            .args(["--no-ext-diff", "--no-textconv", "--no-relative"])
            .args(["--ignore-submodules=none", "-M"])
            .args(["--diff-merges=first-parent", "--numstat", "-z"])
            .arg(format!("--format={STAT_HEADER}"))
            .arg("--end-of-options")
            .args(hashes)
            .arg("--")
            .args(paths);
        parse_stats(&run("show", cmd)?)
    }
}

/// Reads `git show --numstat -z` printed with [`STAT_HEADER`]. Every field
/// ends in NUL. A file is `added\tdeleted\tpath`, with `-` for the counts of
/// a binary file; a renamed or copied file has an empty path and its two
/// names follow as fields of their own. Names are never looked at, only
/// stepped over, so nothing a name holds can be taken for a count.
pub(super) fn parse_stats(out: &[u8]) -> Result<Vec<(String, Stat)>, Error> {
    let unexpected = || Error::new("show", "unexpected output while measuring commits");
    let mut stats: Vec<(String, Stat)> = Vec::new();
    let mut fields = out.split(|&b| b == 0);
    while let Some(field) = fields.next() {
        if let Some(hash) = field.strip_prefix(&[FIELD_SEP]) {
            if !is_hash(hash) {
                return Err(unexpected());
            }
            stats.push((String::from_utf8_lossy(hash).into_owned(), Stat::default()));
            continue;
        }
        // git separates the changes from the header with an empty line.
        let file = field.trim_ascii_start();
        if file.is_empty() {
            continue;
        }
        let Some((_, stat)) = stats.last_mut() else {
            return Err(unexpected());
        };
        let mut parts = file.splitn(3, |&b| b == b'\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(unexpected());
        };
        let (Some(added), Some(deleted)) = (count(added), count(deleted)) else {
            return Err(unexpected());
        };
        stat.files += 1;
        stat.added = stat.added.saturating_add(added);
        stat.deleted = stat.deleted.saturating_add(deleted);
        if path.is_empty() {
            // The old and the new name of a rename or copy.
            fields.next();
            fields.next();
        }
    }
    Ok(stats)
}

/// Reads one count of `--numstat`, where `-` stands for a binary file,
/// which has no lines to count.
fn count(field: &[u8]) -> Option<usize> {
    if field == b"-" {
        return Some(0);
    }
    if field.is_empty() || !field.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Only a count too large for any file fails to parse.
    Some(
        std::str::from_utf8(field)
            .ok()?
            .parse()
            .unwrap_or(usize::MAX),
    )
}

impl LogStream {
    /// Reads up to `n` commits. Once the tail is not [`Tail::More`] the
    /// stream has ended, and reading on returns the same ending with no
    /// commits.
    pub fn next_batch(&mut self, n: usize) -> Batch {
        let mut commits = Vec::new();
        let mut record = Vec::new();
        while self.end.is_none() && commits.len() < n {
            record.clear();
            let read = self.reader.read_until(0, &mut record);
            if self.process.is_stopped() {
                // What was read, even a whole commit, was printed before
                // the stop and is no longer wanted. The kill is repeated in
                // case the flag was seen before the stopper got to it.
                self.process.kill();
                let _ = self.process.wait();
                self.end = Some(Err(Error::new("log", "stopped")));
                break;
            }
            let at_end = !matches!(read, Ok(n) if n > 0 && record.ends_with(&[0]));
            if record.ends_with(&[0]) {
                record.pop();
            }
            let text = record.trim_ascii_start();
            if !text.is_empty() {
                match parse_record(text) {
                    Ok(commit) => commits.push(commit),
                    Err(e) => {
                        self.process.kill();
                        let _ = self.process.wait();
                        self.end = Some(Err(e));
                        break;
                    }
                }
            }
            if at_end {
                let exit = self.process.wait();
                self.end = Some(match read {
                    Err(e) => exit.and(Err(Error::new("log", e))),
                    Ok(_) => exit,
                });
            }
        }
        let tail = match &self.end {
            None => Tail::More,
            Some(Ok(())) => Tail::Done,
            Some(Err(e)) => Tail::Failed(e.clone()),
        };
        Batch { commits, tail }
    }

    /// A handle that stops the stream from another thread.
    pub fn stopper(&self) -> LogStopper {
        LogStopper(Arc::clone(&self.process))
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        if self.end.is_none() {
            self.process.kill();
            let _ = self.process.wait();
        }
    }
}

/// Reads one record printed with [`RECORD_FORMAT`] followed by free text.
pub(super) fn parse_record(record: &[u8]) -> Result<Commit, Error> {
    let fields: Vec<&[u8]> = record.splitn(7, |&b| b == FIELD_SEP).collect();
    let &[hash, short, time, parents, refs, author, subject] = fields.as_slice() else {
        return Err(unexpected_output());
    };
    if !is_hash(hash) {
        return Err(unexpected_output());
    }
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let short = text(short);
    let time = std::str::from_utf8(time)
        .ok()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| {
            let bad = String::from_utf8_lossy(time);
            Error::new("log", format_args!("commit {short}: bad date {bad:?}"))
        })?;
    Ok(Commit {
        hash: text(hash),
        short,
        time,
        parents: parents
            .split(|b| b.is_ascii_whitespace())
            .filter(|p| !p.is_empty())
            .count(),
        refs: parse_refs(&String::from_utf8_lossy(refs)),
        author: text(author),
        subject: text(subject),
    })
}

fn unexpected_output() -> Error {
    Error::new(
        "log",
        "unexpected output (chifle accepts revisions, paths and options that filter commits)",
    )
}

/// Reads the `%D` decoration list as printed with `--decorate=full`, for
/// example `HEAD -> refs/heads/main, tag: refs/tags/v1`.
fn parse_refs(list: &str) -> Vec<Ref> {
    let mut refs = Vec::new();
    for item in list.split(", ").filter(|item| !item.is_empty()) {
        let parsed = if item == "HEAD" {
            Ref::new(RefKind::Head, "HEAD")
        } else if let Some(name) = item.strip_prefix("HEAD -> ") {
            Ref::new(
                RefKind::Head,
                name.strip_prefix("refs/heads/").unwrap_or(name),
            )
        } else if let Some(name) = item.strip_prefix("tag: ") {
            Ref::new(
                RefKind::Tag,
                name.strip_prefix("refs/tags/").unwrap_or(name),
            )
        } else if let Some(name) = item.strip_prefix("refs/heads/") {
            Ref::new(RefKind::Branch, name)
        } else if let Some(name) = item.strip_prefix("refs/remotes/") {
            if name.ends_with("/HEAD") {
                continue; // an alias for the remote's default branch
            }
            Ref::new(RefKind::Remote, name)
        } else {
            Ref::new(RefKind::Other, item.strip_prefix("refs/").unwrap_or(item))
        };
        refs.push(parsed);
    }
    refs
}

/// Separates command-line arguments at the first `--` into revisions and
/// options, and the paths that follow.
pub fn split_args(args: &[OsString]) -> (&[OsString], &[OsString]) {
    match args.iter().position(|a| a == "--") {
        Some(i) => (&args[..i], &args[i + 1..]),
        None => (args, &[]),
    }
}

/// A full object name: forty hex digits, or more under SHA-256.
fn is_hash(s: &[u8]) -> bool {
    s.len() >= 40 && s.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn record(fields: &[&str]) -> Vec<u8> {
        fields.join("\x1f").into_bytes()
    }

    #[test]
    fn a_record_becomes_a_commit() {
        let parents = format!("{HASH} {HASH}");
        let rec = record(&[
            HASH,
            "0123456",
            "1767323045",
            &parents,
            "HEAD -> refs/heads/main, tag: refs/tags/v1.0, refs/remotes/origin/main",
            "Ana Example",
            "Add the parser",
        ]);
        let c = parse_record(&rec).unwrap();
        assert_eq!(c.hash, HASH);
        assert_eq!(c.short, "0123456");
        assert_eq!(c.time, 1_767_323_045);
        assert_eq!(c.parents, 2);
        assert!(c.is_merge());
        assert_eq!(c.author, "Ana Example");
        assert_eq!(c.subject, "Add the parser");
        assert_eq!(
            c.refs,
            vec![
                Ref::new(RefKind::Head, "main"),
                Ref::new(RefKind::Tag, "v1.0"),
                Ref::new(RefKind::Remote, "origin/main"),
            ]
        );
    }

    #[test]
    fn a_root_commit_has_no_parents_and_may_have_no_text() {
        let c = parse_record(&record(&[HASH, "0123456", "0", "", "", "", ""])).unwrap();
        assert_eq!((c.parents, c.refs.len()), (0, 0));
        assert_eq!((c.author.as_str(), c.subject.as_str()), ("", ""));
    }

    #[test]
    fn separators_in_free_text_do_not_shift_the_fields() {
        // An author and a subject that try to pass for more fields.
        let rec = record(&[
            HASH,
            "0123456",
            "5",
            "",
            "",
            "Mallory",
            "subject\x1fwith\x1fseparators, tag: refs/tags/fake",
        ]);
        let c = parse_record(&rec).unwrap();
        assert_eq!(c.author, "Mallory");
        assert_eq!(
            c.subject,
            "subject\x1fwith\x1fseparators, tag: refs/tags/fake"
        );
        assert!(c.refs.is_empty());
    }

    #[test]
    fn a_separator_in_the_author_cannot_add_refs() {
        let rec = record(&[
            HASH,
            "0123456",
            "5",
            "",
            "refs/heads/real",
            "Eve\x1ftag: refs/tags/v9.9-signed",
            "Innocent subject",
        ]);
        let c = parse_record(&rec).unwrap();
        assert_eq!(c.refs, vec![Ref::new(RefKind::Branch, "real")]);
        assert_eq!(c.author, "Eve");
    }

    #[test]
    fn text_that_is_not_utf8_is_kept_readable() {
        let mut rec = record(&[HASH, "0123456", "5", "", "", "Bj"]);
        rec.extend_from_slice(b"\xf6rn\x1fcaf\xe9");
        let c = parse_record(&rec).unwrap();
        assert_eq!(c.author, "Bj\u{fffd}rn");
        assert_eq!(c.subject, "caf\u{fffd}");
    }

    #[test]
    fn other_output_is_rejected() {
        for rec in [
            "commit 0123456789abcdef0123456789abcdef01234567",
            "diff --git a/x b/x\n--- a/x\n+++ b/x",
            "0123456789abcdef0123456789abcdef01234567\x1f0123456\x1f5",
            "0123456\x1f0123456\x1f5\x1f\x1f\x1fAna\x1fshort hash first",
            "0123456789ABCDEF0123456789ABCDEF01234567\x1fa\x1f5\x1f\x1f\x1fAna\x1fupper",
            "",
        ] {
            let e = parse_record(rec.as_bytes()).unwrap_err();
            assert!(e.to_string().contains("unexpected output"), "{rec:?}: {e}");
        }
        let e = parse_record(&record(&[HASH, "0123456", "soon", "", "", "Ana", "s"])).unwrap_err();
        assert_eq!(e.to_string(), "git log: commit 0123456: bad date \"soon\"");
    }

    #[test]
    fn refs_of_every_kind() {
        let cases: &[(&str, &[(RefKind, &str)])] = &[
            ("", &[]),
            ("HEAD", &[(RefKind::Head, "HEAD")]),
            ("HEAD -> refs/heads/main", &[(RefKind::Head, "main")]),
            (
                "HEAD -> refs/heads/feature/x, refs/heads/main",
                &[(RefKind::Head, "feature/x"), (RefKind::Branch, "main")],
            ),
            (
                "refs/heads/feature/login",
                &[(RefKind::Branch, "feature/login")],
            ),
            (
                "tag: refs/tags/v1, tag: refs/tags/release/2",
                &[(RefKind::Tag, "v1"), (RefKind::Tag, "release/2")],
            ),
            (
                "refs/remotes/origin/main, refs/remotes/origin/HEAD",
                &[(RefKind::Remote, "origin/main")],
            ),
            (
                "refs/remotes/origin/HEAD, refs/remotes/origin/main",
                &[(RefKind::Remote, "origin/main")],
            ),
            ("refs/stash", &[(RefKind::Other, "stash")]),
            ("refs/notes/commits", &[(RefKind::Other, "notes/commits")]),
        ];
        for (list, want) in cases {
            let want: Vec<Ref> = want.iter().map(|&(k, n)| Ref::new(k, n)).collect();
            assert_eq!(parse_refs(list), want, "{list:?}");
        }
    }

    fn stat(files: usize, added: usize, deleted: usize) -> Stat {
        Stat {
            files,
            added,
            deleted,
        }
    }

    #[test]
    fn sizes_are_summed_per_commit() {
        let other = "fedcba9876543210fedcba9876543210fedcba98";
        let out = format!(
            "\x1f{HASH}\0\n2\t1\ta.txt\0-\t-\tlogo.png\010\t0\t\0old name\0new\tname\0\
             \x1f{other}\0\
             \x1f{HASH}\0\n0\t7\tgone.txt\0"
        );
        assert_eq!(
            parse_stats(out.as_bytes()).unwrap(),
            [
                (HASH.to_owned(), stat(3, 12, 1)),
                (other.to_owned(), stat(0, 0, 0)),
                (HASH.to_owned(), stat(1, 0, 7)),
            ]
        );
        assert_eq!(parse_stats(b"").unwrap(), []);
    }

    #[test]
    fn names_that_look_like_counts_or_headers_are_stepped_over() {
        // The names of a rename are fields of their own, and here one looks
        // like another file and the other like the start of a commit.
        let out = format!(
            "\x1f{HASH}\0\x001\t1\t\x009\t9\tfake\0\x1f{HASH}\0\
             3\t0\tline\nbreak\t\"quoted\" café\0"
        )
        .into_bytes();
        // The literal above is UTF-8: put the byte that is not back.
        let mut bytes = out;
        let at = bytes.windows(2).position(|w| w == "é".as_bytes()).unwrap();
        bytes.splice(at..at + 2, [0xe9]);
        assert_eq!(
            parse_stats(&bytes).unwrap(),
            [(HASH.to_owned(), stat(2, 4, 1))]
        );
    }

    #[test]
    fn output_that_is_not_numstat_is_rejected() {
        for out in [
            "1\t2\ta.txt\0".to_owned(),
            format!("\x1f{HASH}\0one\ttwo\ta.txt\0"),
            format!("\x1f{HASH}\0\n1\t2\0"),
            format!("\x1f{HASH}\0diff --git a/x b/x\n"),
            "\x1fnot-a-hash\0".to_owned(),
        ] {
            assert!(parse_stats(out.as_bytes()).is_err(), "{out:?}");
        }
        let huge = format!("\x1f{HASH}\0{}\t0\tbig\0", "9".repeat(40));
        assert_eq!(parse_stats(huge.as_bytes()).unwrap()[0].1.added, usize::MAX);
    }

    #[test]
    fn arguments_split_at_the_first_separator() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let all = args(&["main", "--all", "--", "src", "--", "docs"]);
        let (revs, paths) = split_args(&all);
        assert_eq!(revs, args(&["main", "--all"]));
        assert_eq!(paths, args(&["src", "--", "docs"]));

        let all = args(&["main"]);
        assert_eq!(split_args(&all), (&all[..], &[][..]));
        let all = args(&["--"]);
        assert_eq!(split_args(&all), (&[][..], &[][..]));
    }
}
