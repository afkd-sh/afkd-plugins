//! `afkd-jira`: the `@afkd/jira` trigger plugin. It speaks afkd's plugin protocol on stdin
//! and stdout, one JSON line each way, claims Jira Cloud issues as units, and does the
//! actions a slot calls on them.
#![deny(clippy::unwrap_used, clippy::expect_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod actions;
mod adf;
mod claim;
mod client;
mod common;
mod error;
mod http;
mod issue;
#[cfg(test)]
mod manifest;
mod multipart;
mod plugin;
mod rfc3339;
mod settings;
mod site;
mod wire;

/// The stand-in for Jira the integration tests run against, for the client's own tests.
#[cfg(test)]
#[path = "../tests/common/fake.rs"]
mod fake;

use std::io::{BufRead, Write};
use std::process::ExitCode;

use crate::common::{StderrDiag, SystemClock};
use crate::plugin::{Answer, Plugin};
use crate::wire::Request;

/// Where the brief lands in the run's folder.
const TASK_FILE: &str = "task/README.md";

/// The exit status of a plugin whose pipe to afkd broke, or that read what is no request.
const BROKEN: u8 = 2;

fn main() -> ExitCode {
    let mut plugin = Plugin::new(Box::new(SystemClock), Box::new(StderrDiag));
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            return ExitCode::from(BROKEN);
        };
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(e) => {
                eprintln!("afkd-jira: afkd sent a line that is not a request ({e})");
                return ExitCode::from(BROKEN);
            }
        };
        match plugin.answer(request) {
            Answer::Reply(reply) => {
                if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                    return ExitCode::from(BROKEN);
                }
            }
            Answer::Fatal(reason) => {
                eprintln!("afkd-jira: {reason}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
