use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Default)]
pub struct Params {
    values: HashMap<String, String>,
}

impl Params {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|err| {
            Error::Io(std::io::Error::new(
                err.kind(),
                format!("failed opening parameter file {}: {err}", path.display()),
            ))
        })?;
        Self::parse(&text, &path.display().to_string())
    }

    pub fn parse(text: &str, source: &str) -> Result<Self> {
        let mut params = Params::default();
        for (line_no, raw_line) in text.lines().enumerate() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(Error::Format(format!(
                    "bad line {} in {source} parameter file",
                    line_no + 1
                )));
            };
            params
                .values
                .insert(key.trim().to_string(), value.trim().to_string());
        }
        Ok(params)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.values.insert(key.into(), value.into());
    }

    pub fn require(&self, key: &str) -> Result<&str> {
        self.get(key).ok_or_else(|| {
            Error::Format(format!(
                "parameter value \"{key}\" is missing, unable to continue"
            ))
        })
    }

    pub fn require_u64(&self, key: &str) -> Result<u64> {
        let value = self.require(key)?;
        let trimmed = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"));
        let parsed = match trimmed {
            Some(hex) => u64::from_str_radix(hex, 16),
            None => value.parse::<u64>(),
        };
        parsed.map_err(|_| {
            Error::Format(format!(
                "parameter value \"{key}\" is not an integer: {value}"
            ))
        })
    }

    pub fn u64_or(&self, key: &str, default: u64) -> Result<u64> {
        if self.contains(key) {
            self.require_u64(key)
        } else {
            Ok(default)
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.values.iter()
    }
}
