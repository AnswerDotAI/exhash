//! Structured commands shared by the compact syntax and language bindings.
use crate::parse::{build_regex, command_from_parts, parse_whole_address, split_text_payload, subst};
use crate::{Address, Command, EditError, Subcommand};

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum CommandField { Str(String), Seq(Vec<CommandField>) }

pub fn command_from_fields(fields: &[CommandField]) -> Result<Command, EditError> {
    let [CommandField::Str(addr), CommandField::Str(op), rest @ ..] = fields else {
        return Err(EditError::new("command must start with (address, op) strings"));
    };
    command_from_parts(addr, subcommand_from_fields(op, rest)?)
}

pub(crate) fn subcommand_from_fields(op: &str, fields: &[CommandField]) -> Result<Subcommand, EditError> {
    if let "g" | "g!" | "v" = op {
        let [CommandField::Str(pattern), CommandField::Seq(inner)] = fields else {
            return Err(EditError::new(format!("{op} takes (pattern, (subcommand, ...))")));
        };
        let [CommandField::Str(iop), irest @ ..] = inner.as_slice() else { return Err(EditError::new("global subcommand must start with an op string")); };
        return global(op, pattern, subcommand_from_fields(iop, irest)?);
    }
    let fields = fields.iter().map(|f| match f {
        CommandField::Str(s) => Ok(s.as_str()), CommandField::Seq(_) => Err(EditError::new(format!("{op} fields must be strings")))
    }).collect::<Result<Vec<_>, _>>()?;
    subcommand(op, &fields)
}

/// Build any operation but a global from its fields.
pub(crate) fn subcommand(op: &str, fields: &[&str]) -> Result<Subcommand, EditError> {
    Ok(match (op, fields) {
        ("d", []) => Subcommand::Delete,
        ("p", []) => Subcommand::Print,
        ("j", []) => Subcommand::Join,
        ("sort", []) => Subcommand::Sort,
        ("a" | "i" | "c", [text]) => text_command(op, split_text_payload(text)),
        ("s", [pattern, replacement]) => Subcommand::Substitute(subst(pattern, replacement, "")?),
        ("s", [pattern, replacement, flags]) => Subcommand::Substitute(subst(pattern, replacement, flags)?),
        ("y", [source, dest]) if source.chars().count() == dest.chars().count() => Subcommand::Transliterate { source: (*source).into(), dest: (*dest).into() },
        ("y", [_, _]) => return Err(EditError::new("transliterate source and destination must have the same number of characters")),
        ("m" | "t", [dest]) => transfer(op, parse_whole_address(dest)?)?,
        (">" | "<", [] | [_]) => {
            let levels = fields.first().map_or("", |s| s.trim());
            let levels = if levels.is_empty() { 1 } else { levels.parse().map_err(|_| EditError::new(format!("invalid number: {levels:?}")))? };
            if op == ">" { Subcommand::Indent { levels } } else { Subcommand::Dedent { levels } }
        }
        _ => {
            let usage = match op {
                "d" | "p" | "j" | "sort" => "no fields", "a" | "i" | "c" => "(text)", "s" => "(pattern, replacement[, flags])", "y" => "(source, dest)",
                "m" | "t" => "(destination)", ">" | "<" => "([levels])", _ => return Err(EditError::new(format!("unknown command: {op}")))
            };
            return Err(EditError::new(format!("{op} takes {usage}, not {} field(s)", fields.len())));
        }
    })
}

/// `a`, `i` or `c` with its lines.
pub(crate) fn text_command(op: &str, lines: Vec<String>) -> Subcommand {
    match op { "a" => Subcommand::Append(lines), "i" => Subcommand::Insert(lines), _ => Subcommand::Change(lines) }
}

/// `g`, or its inverses `g!` and `v`.
pub(crate) fn global(op: &str, pattern: &str, cmd: Subcommand) -> Result<Subcommand, EditError> {
    if matches!(cmd, Subcommand::Global { .. }) { return Err(EditError::new("global commands cannot nest")); }
    Ok(Subcommand::Global { invert: op != "g", re: build_regex(pattern, false)?, cmd: Box::new(cmd) })
}

/// `m` or `t` to the line after `dest`.
pub(crate) fn transfer(op: &str, dest: Address) -> Result<Subcommand, EditError> {
    match dest {
        Address::WholeFile => Err(EditError::new(format!("destination % is not allowed for {op}"))),
        Address::Line(n) => Err(EditError::new(format!("destination {n} for {op} needs a hash (lineno|hash|)"))),
        _ => Ok(if op == "m" { Subcommand::Move { dest } } else { Subcommand::Copy { dest } }),
    }
}
