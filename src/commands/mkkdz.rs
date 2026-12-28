use std::collections::HashMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use crate::cli::{has_help, parse_options, OptSpec};
use crate::commands::unkdz::copy_exact;
use crate::error::{Error, Result};
use crate::format::kdz::{KdzEntry, KDZ_MAGIC_V2};
use crate::format::params::Params;

const HELP: &str = "\
Usage: kdzextractor mkkdz -f FILE (-m | -l) [-d DIR]

Rebuild an LG KDZ container from files extracted with unkdz.

Options:
  -f, --file FILE   output KDZ file to create
  -m, --make        create the KDZ file
  -l, --list        list payloads that would be written
  -d, --dir DIR     input directory (default: kdzextracted)
  -h, --help        show this help
";

struct Payload {
    name: String,
    head_index: usize,
}

struct KdzPlan {
    data_start: u64,
    payloads: Vec<Payload>,
    headers: Vec<String>,
}

pub fn run(args: &[String]) -> Result<()> {
    if has_help(args) {
        print!("{HELP}");
        return Ok(());
    }

    let parsed = parse_options(
        args,
        &[
            OptSpec::value(Some('f'), "file"),
            OptSpec::flag(Some('l'), "list"),
            OptSpec::flag(Some('m'), "make"),
            OptSpec::value(Some('d'), "dir"),
        ],
    )?;

    if parsed.has("list") == parsed.has("make") {
        return Err(Error::Usage(
            "exactly one of --list or --make is required".into(),
        ));
    }
    if !parsed.positionals.is_empty() {
        return Err(Error::Usage(format!(
            "unexpected positional argument \"{}\"",
            parsed.positionals[0]
        )));
    }

    let output = parsed.require_value("file")?;
    let indir = Path::new(parsed.value("dir").unwrap_or("kdzextracted"));

    let plan = load_plan(indir)?;

    if parsed.has("list") {
        println!("[+] Found {} payloads:", plan.headers.len());
        for (index, name) in plan.headers.iter().enumerate() {
            println!("{:2} : {}", index, name);
        }
        return Ok(());
    }

    let mut out = File::create(output).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed creating output KDZ file {output}: {err}"),
        ))
    })?;
    out.seek(SeekFrom::Start(plan.data_start))?;

    let mut file_info: HashMap<String, (u64, u64)> = HashMap::new();
    let mut current = plan.data_start;
    for payload in &plan.payloads {
        println!("[+] Writing {} to output file {}", payload.name, output);
        let mut input = File::open(indir.join(&payload.name)).map_err(|err| {
            Error::Io(std::io::Error::new(
                err.kind(),
                format!(
                    "failed opening payload {}: {err}",
                    indir.join(&payload.name).display()
                ),
            ))
        })?;
        let length = input.metadata()?.len();
        copy_exact(&mut input, &mut out, length)?;
        file_info.insert(payload.name.clone(), (current, length));
        current += length;
    }

    println!("\n[+] Writing headers to {output}");
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&KDZ_MAGIC_V2)?;
    let last_header = plan.headers.len().saturating_sub(1);
    for (header_index, name) in plan.headers.iter().enumerate() {
        if header_index == last_header {
            out.write_all(&[0x03])?;
        }
        let (offset, length) = file_info.get(name).copied().ok_or_else(|| {
            Error::Format(format!("payload {name:?} is missing while writing headers"))
        })?;
        let entry = KdzEntry {
            name: name.clone(),
            length,
            offset,
        };
        out.write_all(&entry.to_bytes()?)?;
    }
    out.flush()?;
    println!("[+] Done!");
    Ok(())
}

fn load_plan(indir: &Path) -> Result<KdzPlan> {
    let params = Params::load(&indir.join(".kdz.params"))?;
    let version = params.require_u64("version")?;
    if version != 2 {
        return Err(Error::Unsupported(
            "File format version not 2, cannot continue".into(),
        ));
    }
    let data_start = params.require_u64("dataStart")?;
    params.require("payload0")?;
    params.require("payload0head")?;

    let mut payloads = Vec::new();
    let mut headers_by_index: HashMap<usize, String> = HashMap::new();
    let mut index = 0usize;
    loop {
        let key = format!("payload{index}");
        let Some(name) = params.get(&key) else {
            break;
        };
        let head_key = format!("payload{index}head");
        let head = params.require_u64(&head_key)? as usize;
        payloads.push(Payload {
            name: name.to_string(),
            head_index: head,
        });
        headers_by_index.insert(head, name.to_string());
        index += 1;
    }
    if payloads.is_empty() || index == 0 {
        return Err(Error::Format(
            "Parameter value \"payload0\" is missing, unable to continue".into(),
        ));
    }

    let mut headers = Vec::with_capacity(payloads.len());
    for header_index in 0..payloads.len() {
        let name = headers_by_index
            .get(&header_index)
            .cloned()
            .ok_or_else(|| {
                Error::Format(format!(
                    "parameter value for header index {header_index} is missing"
                ))
            })?;
        headers.push(name);
    }
    for payload in &payloads {
        if payload.head_index >= headers.len() {
            return Err(Error::Format(format!(
                "payload {} has out of range header index {}",
                payload.name, payload.head_index
            )));
        }
    }

    Ok(KdzPlan {
        data_start,
        payloads,
        headers,
    })
}
