use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy)]
pub struct OptSpec {
    pub short: Option<char>,
    pub long: &'static str,
    pub takes_value: bool,
}

impl OptSpec {
    pub const fn flag(short: Option<char>, long: &'static str) -> Self {
        OptSpec {
            short,
            long,
            takes_value: false,
        }
    }

    pub const fn value(short: Option<char>, long: &'static str) -> Self {
        OptSpec {
            short,
            long,
            takes_value: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct ParsedArgs {
    flags: HashSet<String>,
    values: HashMap<String, Vec<String>>,
    pub positionals: Vec<String>,
}

impl ParsedArgs {
    pub fn has(&self, long: &str) -> bool {
        self.flags.contains(long) || self.values.contains_key(long)
    }

    pub fn value(&self, long: &str) -> Option<&str> {
        self.values
            .get(long)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    pub fn values(&self, long: &str) -> &[String] {
        self.values.get(long).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn require_value(&self, long: &str) -> Result<&str> {
        self.value(long)
            .ok_or_else(|| Error::Usage(format!("missing required option --{long}")))
    }

    pub fn parse_ids(&self) -> Result<Vec<usize>> {
        let mut out = Vec::with_capacity(self.positionals.len());
        for raw in &self.positionals {
            let id = raw
                .parse::<usize>()
                .map_err(|_| Error::Usage(format!("bad value \"{raw}\" (must be number)")))?;
            out.push(id);
        }
        Ok(out)
    }
}

pub fn parse_options(args: &[String], specs: &[OptSpec]) -> Result<ParsedArgs> {
    let mut parsed = ParsedArgs::default();
    let mut index = 0usize;
    let mut only_positionals = false;

    while index < args.len() {
        let arg = &args[index];
        if only_positionals || arg == "-" || !arg.starts_with('-') {
            parsed.positionals.push(arg.clone());
            index += 1;
            continue;
        }
        if arg == "--" {
            only_positionals = true;
            index += 1;
            continue;
        }

        let (spec, inline_value) = if let Some(rest) = arg.strip_prefix("--") {
            let (name, value) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (rest, None),
            };
            let found = specs
                .iter()
                .find(|spec| spec.long == name)
                .ok_or_else(|| Error::Usage(format!("unknown option \"{arg}\"")))?;
            (found, value)
        } else {
            let mut chars = arg[1..].chars();
            let short = chars
                .next()
                .ok_or_else(|| Error::Usage(format!("invalid option \"{arg}\"")))?;
            let rest: String = chars.collect();
            let found = specs
                .iter()
                .find(|spec| spec.short == Some(short))
                .ok_or_else(|| Error::Usage(format!("unknown option \"-{short}\"")))?;
            let value = if rest.is_empty() { None } else { Some(rest) };
            (found, value)
        };

        if spec.takes_value {
            let value = match inline_value {
                Some(value) => value,
                None => {
                    index += 1;
                    args.get(index).cloned().ok_or_else(|| {
                        Error::Usage(format!("option \"--{}\" requires a value", spec.long))
                    })?
                }
            };
            parsed
                .values
                .entry(spec.long.to_string())
                .or_default()
                .push(value);
        } else {
            if let Some(value) = inline_value {
                return Err(Error::Usage(format!(
                    "option \"--{}\" does not take a value (got \"{value}\")",
                    spec.long
                )));
            }
            parsed.flags.insert(spec.long.to_string());
        }
        index += 1;
    }

    Ok(parsed)
}

pub fn has_help(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "-h" || arg == "--help")
}
