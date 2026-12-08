//! Carries out the [`Request`]s of the interface. Every read of git runs on
//! a thread of its own and reports back with a [`Msg`], so the interface
//! never waits on a process.

use std::ffi::OsString;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::git::{self, Batch, LogStopper, Repo, Tail};
use crate::ui::{Msg, Request, Target};

/// How many commits one read takes from git.
const LOG_BATCH: usize = 500;

type Reply = Arc<dyn Fn(Msg) + Send + Sync>;

/// Runs git for the interface. Dropping it stops the log it is reading.
pub struct Worker {
    repo: Arc<Repo>,
    /// What the user passed for `git log`: revisions, filtering options, and
    /// paths after a `--`. The paths also limit diffs and the status.
    args: Arc<[OsString]>,
    reply: Reply,
    log: Option<LogTask>,
}

/// The thread that reads the log of one generation.
struct LogTask {
    generation: u64,
    /// Each send asks for one more batch. Hanging up ends the thread.
    wanted: Sender<()>,
    cancel: Arc<Cancel>,
}

/// Lets a log be stopped from the moment it is asked for, which is before
/// its git process exists.
#[derive(Default)]
struct Cancel(Mutex<CancelState>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    stopper: Option<LogStopper>,
}

impl Cancel {
    fn state(&self) -> std::sync::MutexGuard<'_, CancelState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cancel(&self) {
        let mut state = self.state();
        state.cancelled = true;
        if let Some(stopper) = state.stopper.take() {
            stopper.stop();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }

    /// Hands over the means to stop the process, and reports whether the log
    /// is still wanted. It is stopped on the spot when it is not.
    fn arm(&self, stopper: LogStopper) -> bool {
        let mut state = self.state();
        if state.cancelled {
            stopper.stop();
            return false;
        }
        state.stopper = Some(stopper);
        true
    }
}

impl Worker {
    /// A worker that reads `repo` and passes every answer to `reply`, which
    /// is called from the threads the worker starts.
    pub fn new(
        repo: Repo,
        args: Vec<OsString>,
        reply: impl Fn(Msg) + Send + Sync + 'static,
    ) -> Self {
        Self {
            repo: Arc::new(repo),
            args: args.into(),
            reply: Arc::new(reply),
            log: None,
        }
    }

    /// Starts on a request and returns at once.
    pub fn run(&mut self, request: Request) {
        let (repo, args, reply) = (self.repo.clone(), self.args.clone(), self.reply.clone());
        match request {
            Request::StartLog { generation } => self.start_log(generation),
            Request::NextLog { generation } => {
                if let Some(task) = self.log.as_ref().filter(|t| t.generation == generation) {
                    // A thread that has gone has already said how the log
                    // ended.
                    let _ = task.wanted.send(());
                }
            }
            Request::Head => {
                thread::spawn(move || reply(Msg::Head(repo.head())));
            }
            Request::Dirty => {
                thread::spawn(move || reply(Msg::Dirty(repo.dirty(git::split_args(&args).1))));
            }
            Request::Stats { hashes } => {
                thread::spawn(move || {
                    let result = repo.stats(&hashes, git::split_args(&args).1);
                    reply(Msg::Stats { hashes, result });
                });
            }
            Request::Diff {
                request,
                target,
                context,
            } => {
                thread::spawn(move || {
                    let paths = git::split_args(&args).1;
                    let result = match &target {
                        Target::Commit(hash) => repo.show(hash, context, paths),
                        Target::Worktree => repo.uncommitted(context, paths),
                    };
                    reply(Msg::Diff { request, result });
                });
            }
        }
    }

    fn start_log(&mut self, generation: u64) {
        self.stop_log();
        let (wanted, requests) = mpsc::channel::<()>();
        let cancel = Arc::new(Cancel::default());
        self.log = Some(LogTask {
            generation,
            wanted,
            cancel: cancel.clone(),
        });
        let (repo, args, reply) = (self.repo.clone(), self.args.clone(), self.reply.clone());
        thread::spawn(move || {
            let send = |commits, tail| {
                if !cancel.is_cancelled() {
                    reply(Msg::Log {
                        generation,
                        batch: Batch { commits, tail },
                    });
                }
            };
            // With no commits yet and no arguments there is nothing to ask
            // git for, and asking would only produce an error.
            if args.is_empty() && repo.head().is_ok_and(|head| head.is_unborn()) {
                return send(Vec::new(), Tail::Done);
            }
            let mut stream = match repo.log(&args) {
                Ok(stream) => stream,
                Err(e) => return send(Vec::new(), Tail::Failed(e)),
            };
            if !cancel.arm(stream.stopper()) {
                return;
            }
            loop {
                let Batch { commits, tail } = stream.next_batch(LOG_BATCH);
                let more = tail == Tail::More;
                send(commits, tail);
                // git waits on its pipe here until the next batch is wanted.
                if !more || requests.recv().is_err() {
                    return;
                }
            }
        });
    }

    fn stop_log(&mut self) {
        if let Some(task) = self.log.take() {
            task.cancel.cancel();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_log();
    }
}
