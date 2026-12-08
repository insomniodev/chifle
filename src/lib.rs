//! chifle is a small, read-only terminal viewer for git history: a commit
//! log and, one level in, the diff of a commit, laid out to stay usable on
//! narrow terminals.
//!
//! Dependencies point one way: [`ui`] -> [`render`] -> [`git`]. [`worker`]
//! carries out what the interface asks of git, and [`terminal`] connects
//! both to a real terminal.

pub mod git;
pub mod render;
pub mod terminal;
pub mod ui;
pub mod worker;
