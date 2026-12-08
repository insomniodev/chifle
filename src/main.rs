use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use chifle::git::Repo;
use chifle::terminal;

const USAGE: &str = "\
chifle shows a git log and the diff of each commit.

Usage:
  chifle [options] [revisions] [-- paths]

Revisions, paths and options that filter commits (such as --author=ana,
--since=1.week, -n 50, --all) are passed to git log.

Options:
  --version    print the version
  -h, --help   print this help

Press ? inside chifle for the keys.
";

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    help: bool,
    version: bool,
    /// Everything that is not an option of chifle's own, for `git log`.
    git_args: Vec<OsString>,
}

/// Picks chifle's own options out of the arguments and leaves the rest for
/// `git log`. Nothing after a `--` is an option.
fn parse_args(args: impl IntoIterator<Item = OsString>) -> Options {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--version") => options.version = true,
            Some("-h" | "--help") => options.help = true,
            Some("--") => {
                options.git_args.push(arg);
                options.git_args.extend(args.by_ref());
            }
            _ => options.git_args.push(arg),
        }
    }
    options
}

fn run(args: impl IntoIterator<Item = OsString>) -> Result<(), Box<dyn std::error::Error>> {
    let options = parse_args(args);
    if options.help {
        io::stdout().write_all(USAGE.as_bytes())?;
        return Ok(());
    }
    if options.version {
        writeln!(io::stdout(), "chifle {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(());
    }
    let repo = Repo::open(".")?;
    // Drawing the interface into a file or a pipe would fill it with escape
    // sequences.
    if !io::stdout().is_terminal() {
        return Err("standard output is not a terminal".into());
    }
    terminal::run(repo, options.git_args)?;
    Ok(())
}

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chifle: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn chifles_options_are_picked_out_and_the_rest_is_for_git() {
        let cases: &[(&[&str], Options)] = &[
            (&[], Options::default()),
            (
                &["--author=ana", "--all", "main", "-n", "5"],
                Options {
                    git_args: args(&["--author=ana", "--all", "main", "-n", "5"]),
                    ..Options::default()
                },
            ),
            (
                // Nothing after -- is an option.
                &["main", "--", "--version", "-h"],
                Options {
                    git_args: args(&["main", "--", "--version", "-h"]),
                    ..Options::default()
                },
            ),
            (
                &["-h"],
                Options {
                    help: true,
                    ..Options::default()
                },
            ),
            (
                &["main", "--version"],
                Options {
                    version: true,
                    git_args: args(&["main"]),
                    ..Options::default()
                },
            ),
        ];
        for (given, want) in cases {
            assert_eq!(&parse_args(args(given)), want, "{given:?}");
        }
    }
}
