//! exhash — Verified Line-Addressed File Editor
//!
//! Shared text/file/notebook editing and command parsing for Rust embedders and the Python APIs/CLIs. Python bindings live in the separate `exhash-py` crate.

mod engine;
mod files;
mod lnhash;
mod outline;
mod parse;

pub use engine::{Diff, EditResult, MAXLEN, edit_text, edit_text_with_sw, edited_text};
pub use files::*;
pub use lnhash::{LnHash, format_hash, format_lnhash, format_view_line, line_hash, line_hash_u16, lnhashview, parse_lnhash};
pub use outline::{HeadingRow, LinkRow, scan_code, scan_md, scan_md_cells};
pub use parse::{Address, Command, CommandField, Subcommand, command_from_fields, parse_commands_from_args};

#[derive(Debug, Clone)]
pub struct EditError { msg: String }

impl EditError {
    pub fn new(msg: impl Into<String>) -> Self { Self { msg: msg.into() } }

    pub fn message(&self) -> &str { &self.msg }
}

impl std::fmt::Display for EditError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.msg) } }

impl std::error::Error for EditError {}
