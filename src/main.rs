// The modules are wired into commands by the following commits.
#![allow(dead_code)]

mod broker;
mod hwmon;
mod json;

use std::process::ExitCode;

const USAGE: &str = "Usage: apple-silicon-thermals [get | set <rpm|auto>]";

fn main() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::FAILURE
}
