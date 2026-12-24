//! A fork of the `vte` parser (0.15.0) with a bulk-print fast path. See `ansi.rs`.

// Upstream vte style, kept as is to ease diffing against the original.
#[allow(clippy::manual_is_multiple_of, clippy::collapsible_if)]
pub(crate) mod ansi;
mod params;
mod parser;

pub(crate) use ansi::{Ext, Processor, RunHandler};

impl RunHandler for alacritty_terminal::Term<crate::Listener> {}
