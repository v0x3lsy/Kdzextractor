use std::env;
use std::process;

fn main() {
    let mut args: Vec<String> = env::args().collect();
    let program = args.first().cloned().unwrap_or_default();
    let rest: Vec<String> = if args.len() > 1 {
        args.drain(1..).collect()
    } else {
        Vec::new()
    };

    let result = match kdzextractor_rs::commands::command_from_argv0(&program) {
        Some(command) => kdzextractor_rs::commands::run_command(command, &rest),
        None => kdzextractor_rs::commands::run(&rest),
    };

    if let Err(err) = result {
        eprintln!("[!] {err}");
        process::exit(1);
    }
}
