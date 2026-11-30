//! The default branch this repository works on is `master`, and nothing that publishes or
//! checks out a branch names another.
//!
//! The release workflows publish from the default branch: each has a `push` trigger on it and
//! a `release` job gated on `github.ref`. A workflow still naming the old branch after a
//! rename never runs, so every release silently stops. The gate reads every `.github/workflows`
//! file git tracks, and with the files under `tools/` holds them to:
//!
//! - a `push` trigger's `branches:` names only `master` ([`stray_branches`]);
//! - a `github.ref ==` comparison names only `refs/heads/master` ([`stray_branches`]);
//! - `refs/heads/main`, `origin/main` and `branches: [main]` appear nowhere in them
//!   ([`FORBIDDEN`]).

mod common;

use std::path::Path;

use common::{tracked, REPO_ROOT};

/// The branch this repository works on.
const DEFAULT_BRANCH: &str = "master";

/// Spellings of the old default branch that are never right, wherever they appear.
const FORBIDDEN: &[&str] = &["refs/heads/main", "origin/main", "branches: [main]"];

/// The branch names in a `branches:` value: a flow list `[a, b]` or a single scalar, with any
/// quotes and trailing comment dropped.
fn flow_names(value: &str) -> Vec<&str> {
    let value = value.split('#').next().unwrap_or("");
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|name| name.trim().trim_matches(|c| c == '"' || c == '\''))
        .filter(|name| !name.is_empty())
        .collect()
}

/// The indentation of `line`, in spaces.
fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Every place `text`, a workflow, names a branch other than [`DEFAULT_BRANCH`] where it
/// triggers or gates on one: as `line: what` for each.
///
/// - A `push:` key's `branches:`, as a flow list or as `- name` items beneath it.
/// - A `github.ref ==` comparison against a quoted ref.
fn stray_branches(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let default_ref = format!("refs/heads/{DEFAULT_BRANCH}");
    // The indent of the `push:` key and of the `branches:` key being read, while inside them.
    let mut push: Option<usize> = None;
    let mut branches: Option<usize> = None;
    for (at, line) in text.lines().enumerate() {
        let at = at + 1;
        let trimmed = line.trim();
        let code = !trimmed.is_empty() && !trimmed.starts_with('#');
        if code {
            let depth = indent(line);
            if push.is_some_and(|p| depth <= p) {
                push = None;
            }
            if branches.is_some_and(|b| depth <= b && !trimmed.starts_with("- ")) {
                branches = None;
            }
            if trimmed == "push:" {
                push = Some(depth);
            } else if push.is_some() {
                if let Some(value) = trimmed.strip_prefix("branches:") {
                    let names = flow_names(value);
                    for name in &names {
                        if *name != DEFAULT_BRANCH {
                            found.push(format!("{at}: push branch `{name}`"));
                        }
                    }
                    branches = names.is_empty().then_some(depth);
                } else if branches.is_some() {
                    if let Some(item) = trimmed.strip_prefix("- ") {
                        for name in flow_names(item) {
                            if name != DEFAULT_BRANCH {
                                found.push(format!("{at}: push branch `{name}`"));
                            }
                        }
                    }
                }
            }
        }
        let mut rest = line;
        while let Some(i) = rest.find("github.ref ==") {
            rest = &rest[i + "github.ref ==".len()..];
            let literal = rest
                .trim_start()
                .strip_prefix('\'')
                .and_then(|r| r.split_once('\''))
                .map(|(r, _)| r);
            match literal {
                Some(r) if r == default_ref => {}
                Some(r) => found.push(format!("{at}: github.ref compared with `{r}`")),
                None => found.push(format!("{at}: github.ref compared with a non-literal")),
            }
        }
    }
    found
}

/// The [`FORBIDDEN`] spellings `text` holds, as `line: spelling` for each.
fn forbidden_spellings(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, line) in text.lines().enumerate() {
        for spelling in FORBIDDEN {
            if line.contains(spelling) {
                found.push(format!("{}: `{spelling}`", at + 1));
            }
        }
    }
    found
}

/// The workflows git tracks, and the other files under `tools/`, by path under the root.
fn scanned() -> (Vec<String>, Vec<String>) {
    let paths = tracked();
    let workflows = paths
        .iter()
        .filter(|p| {
            p.strip_prefix(".github/workflows/")
                .is_some_and(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
        })
        .cloned()
        .collect();
    let tools = paths
        .iter()
        .filter(|p| p.starts_with("tools/"))
        .cloned()
        .collect();
    (workflows, tools)
}

/// `path`'s text, or `None` if the tree no longer has it (deleted but still in the index) or
/// it is not text.
fn read(path: &str) -> Option<String> {
    match std::fs::read_to_string(Path::new(REPO_ROOT).join(path)) {
        Ok(text) => Some(text),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
            ) =>
        {
            None
        }
        Err(e) => panic!("cannot read {path}: {e}"),
    }
}

#[test]
fn the_old_default_branch_is_found_and_the_new_one_passes() {
    let old = "\
on:
  push:
    branches: [main]
jobs:
  release:
    if: github.ref == 'refs/heads/main'
";
    let found = stray_branches(old);
    assert_eq!(
        found,
        [
            "3: push branch `main`",
            "6: github.ref compared with `refs/heads/main`"
        ]
    );
    assert_eq!(
        forbidden_spellings(old),
        ["3: `branches: [main]`", "6: `refs/heads/main`"]
    );

    let new = "\
# only master publishes, not main
on:
  push:
    branches: [master]
    paths: ['@afkd/x/**']
  workflow_dispatch:
jobs:
  release:
    if: github.ref == 'refs/heads/master' && needs.a.outputs.ready == 'true'
";
    assert_eq!(stray_branches(new), Vec::<String>::new());
    assert_eq!(forbidden_spellings(new), Vec::<String>::new());

    // A block list, a second name, and a ref that is neither.
    let block = "\
on:
  push:
    branches:
      - master
      - release
  pull_request:
    branches: [main]
jobs:
  a:
    if: github.ref == 'refs/heads/dev'
  b:
    if: github.ref == format('refs/heads/{0}', 'x')
";
    assert_eq!(
        stray_branches(block),
        [
            "5: push branch `release`",
            "10: github.ref compared with `refs/heads/dev`",
            "12: github.ref compared with a non-literal"
        ]
    );

    assert_eq!(
        forbidden_spellings("git rev-parse origin/main"),
        ["1: `origin/main`"]
    );
    assert!(forbidden_spellings("git rev-parse origin/master").is_empty());
}

#[test]
fn every_workflow_works_on_the_default_branch() {
    let (workflows, tools) = scanned();
    assert!(
        workflows.iter().any(|p| p.ends_with("/release.yml")),
        "the sweep found no release workflow among {workflows:?}"
    );

    let mut found = Vec::new();
    for path in &workflows {
        let Some(text) = read(path) else { continue };
        for hit in stray_branches(&text) {
            found.push(format!("{path}:{hit}"));
        }
    }
    for path in workflows.iter().chain(&tools) {
        let Some(text) = read(path) else { continue };
        for hit in forbidden_spellings(&text) {
            found.push(format!("{path}:{hit}"));
        }
    }
    assert!(
        found.is_empty(),
        "{} place(s) name a branch other than `{DEFAULT_BRANCH}`:\n  {}",
        found.len(),
        found.join("\n  ")
    );
}
