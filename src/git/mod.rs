//! Reads history and diffs by running the git binary and parsing its
//! machine-readable output. Nothing here writes to the repository, and nothing
//! here knows about terminals.

mod diff;
mod log;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};

pub use diff::{Diff, DiffLine, FileDiff, Hunk, Status, parse_patch};
pub use log::{Batch, Commit, LogStopper, LogStream, Ref, RefKind, Stat, Tail, split_args};

/// Why git could not be read. Its text names the subcommand and carries what
/// git itself said, which may quote the repository: clean it before drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
}

impl Error {
    pub(crate) fn new(sub: &str, what: impl fmt::Display) -> Self {
        Self {
            message: format!("git {sub}: {what}"),
        }
    }

    /// A failed run, described by the first line git printed about it.
    fn failed(sub: &str, status: ExitStatus, stderr: &[u8]) -> Self {
        let stderr = String::from_utf8_lossy(stderr);
        let line = stderr.trim().lines().next().unwrap_or_default();
        let line = line.strip_prefix("fatal: ").unwrap_or(line);
        if line.is_empty() {
            Self::new(sub, status)
        } else {
            Self::new(sub, line)
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// What HEAD points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// A branch is checked out. `unborn` is set while it has no commits.
    Branch { name: String, unborn: bool },
    /// HEAD names a commit directly, here by its short hash.
    Detached { short: String },
}

impl Head {
    /// True in a repository whose current branch has no commits.
    pub fn is_unborn(&self) -> bool {
        matches!(self, Head::Branch { unborn: true, .. })
    }
}

/// A git repository, read through the git binary.
#[derive(Debug, Clone)]
pub struct Repo {
    /// Where git runs, so relative path arguments resolve.
    dir: PathBuf,
    /// Root of the work tree, when there is one.
    top: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
}

impl Repo {
    /// Checks that `dir` is inside a git repository and returns a `Repo` that
    /// runs git there. The error says what git said: that there is no
    /// repository, or why it will not read the one there is.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::open_with_env(dir, Vec::new())
    }

    /// Like [`Repo::open`], with extra environment for every git process the
    /// `Repo` starts. Tests use it to cut git off from the machine's
    /// configuration without touching the environment of the test process.
    pub fn open_with_env(
        dir: impl Into<PathBuf>,
        env: Vec<(OsString, OsString)>,
    ) -> Result<Self, Error> {
        let mut repo = Self {
            dir: dir.into(),
            top: None,
            env,
        };
        let inside = repo.output("rev-parse", ["--is-inside-work-tree"])?;
        if inside.trim_ascii() == b"true" {
            let top = repo.output("rev-parse", ["--show-toplevel"])?;
            repo.top = Some(path_from_bytes(top.strip_suffix(b"\n").unwrap_or(&top)));
        }
        Ok(repo)
    }

    /// Reports the current branch.
    pub fn head(&self) -> Result<Head, Error> {
        let unborn = !self.has_commits();
        // Not --short, which adds "heads/" when a tag has the same name.
        if let Ok(out) = self.output("symbolic-ref", ["-q", "HEAD"]) {
            let name = String::from_utf8_lossy(out.trim_ascii());
            let name = name.strip_prefix("refs/heads/").unwrap_or(&name);
            return Ok(Head::Branch {
                name: name.to_owned(),
                unborn,
            });
        }
        let out = self.output("rev-parse", ["--short", "HEAD"])?;
        Ok(Head::Detached {
            short: String::from_utf8_lossy(out.trim_ascii()).into_owned(),
        })
    }

    /// Counts the files with uncommitted changes, untracked files included.
    /// It is zero in a repository without a work tree.
    pub fn dirty(&self, paths: &[OsString]) -> Result<usize, Error> {
        Ok(self.status(paths)?.len())
    }

    fn has_commits(&self) -> bool {
        self.output("rev-parse", ["-q", "--verify", "HEAD^{commit}"])
            .is_ok()
    }

    fn status(&self, paths: &[OsString]) -> Result<Vec<StatusEntry>, Error> {
        if self.top.is_none() {
            return Ok(Vec::new());
        }
        let mut cmd = self.command("status");
        cmd.args(["--porcelain=v2", "-z", "--untracked-files=all", "--"])
            .args(paths);
        Ok(parse_status(&run("status", cmd)?))
    }

    /// The one place a git process is put together. `--no-optional-locks`
    /// keeps `git status` from refreshing the index on disk: chifle only
    /// reads. The `-c` settings pin output that user configuration could
    /// otherwise change under the parsers.
    fn command(&self, sub: &str) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.dir)
            .args(["--no-optional-locks", "-c", "core.quotePath=false"])
            .args(["-c", "log.showRoot=true"])
            .arg(sub)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            // The terminal belongs to the interface: git must not read it.
            .stdin(Stdio::null());
        cmd
    }

    fn output<I, S>(&self, sub: &str, args: I) -> Result<Vec<u8>, Error>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.command(sub);
        cmd.args(args);
        run(sub, cmd)
    }
}

/// Runs a git command to its end and returns what it printed.
fn run(sub: &str, mut cmd: Command) -> Result<Vec<u8>, Error> {
    let out = cmd.output().map_err(|e| Error::new(sub, e))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(Error::failed(sub, out.status, &out.stderr))
    }
}

/// Paths come from git as bytes, which on Unix is exactly what a path is.
#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct StatusEntry {
    path: Vec<u8>,
    untracked: bool,
}

/// Reads `git status --porcelain=v2 -z` output. Records end in NUL, and a
/// rename record is followed by one more NUL-terminated field that holds the
/// original path.
fn parse_status(out: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut records = out.split(|&b| b == 0);
    while let Some(record) = records.next() {
        // How many space-separated fields come before the path, which is the
        // last one and may itself contain spaces.
        let before_path = match record.first() {
            Some(b'1') => 8,
            Some(b'2') => {
                records.next(); // the original path
                9
            }
            Some(b'u') => 10,
            Some(b'?') if record.len() > 2 => {
                entries.push(StatusEntry {
                    path: record[2..].to_vec(),
                    untracked: true,
                });
                continue;
            }
            _ => continue,
        };
        if let Some(path) = record
            .splitn(before_path + 1, |&b| b == b' ')
            .nth(before_path)
        {
            entries.push(StatusEntry {
                path: path.to_vec(),
                untracked: false,
            });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracked(path: &str) -> StatusEntry {
        StatusEntry {
            path: path.as_bytes().to_vec(),
            untracked: false,
        }
    }

    #[test]
    fn status_records_of_every_kind() {
        let out = concat!(
            "1 .M N... 100644 100644 100644 1111111 2222222 a file with spaces.txt\0",
            "2 R. N... 100644 100644 100644 1111111 2222222 R100 new name.txt\0old name.txt\0",
            "u UU N... 100644 100644 100644 100644 1111111 2222222 3333333 conflict.txt\0",
            "? untracked dir/file.txt\0",
            "! ignored.txt\0",
            "# branch.oid abc\0",
        );
        assert_eq!(
            parse_status(out.as_bytes()),
            vec![
                tracked("a file with spaces.txt"),
                tracked("new name.txt"),
                tracked("conflict.txt"),
                StatusEntry {
                    path: b"untracked dir/file.txt".to_vec(),
                    untracked: true,
                },
            ]
        );
    }

    #[test]
    fn status_of_nothing_and_of_garbage() {
        assert_eq!(parse_status(b""), vec![]);
        assert_eq!(parse_status(b"\0\0"), vec![]);
        assert_eq!(parse_status(b"1 too short\0?\0? \0"), vec![]);
    }

    #[test]
    fn a_failed_run_is_described_by_gits_first_line() {
        let status = Command::new("false").status();
        let Ok(status) = status else { return };
        let e = Error::failed("log", status, b"fatal: bad revision 'nope'\nhint: more\n");
        assert_eq!(e.to_string(), "git log: bad revision 'nope'");
        let e = Error::failed("log", status, b"  \n");
        assert!(e.to_string().starts_with("git log: exit status"), "{e}");
    }
}
