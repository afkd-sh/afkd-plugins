//! The slot rule afkd's docs hold themselves to, held here too: **a slot written in place names
//! its parameters and leaves their types to its kind** (reference §10.3,
//! `https://afkd.sh/docs/reference/#103-slots`, decision 243). A declared proc, one given a name
//! with `::`, keeps its types.
//!
//! So the gate reads every tracked `README.md`, and refuses:
//!
//! - a slot head that writes a parameter's type ([`slot_heads`]): `on_run proc(run: afkd.Run)`,
//!   where `on_run proc(run)` is the form;
//! - a fence that imports `afkd` and names nothing from it ([`bare_afkd_imports`]): the types
//!   the slot heads no longer write were all that used the import.
//!
//! A slot head is a `proc(` whose parameter list holds a `:` and that follows a key, a name
//! that starts with a lowercase letter or `_`, and nothing but spaces or tabs between the two.
//! The key stands at the start of its line or after a space, a tab, a backtick, `{` or `;`, and
//! is not a keyword (`return proc(x: int) -> int { x }` returns a proc). The list is read past
//! newlines up to the `)` that closes it, so a head a paragraph wrapped is found, and a list
//! that never closes is no hit.
//!
//! What is not a hit: a slot that names its parameters alone (`on_run proc(run)`) or has none
//! (`on_start proc()`); a declared proc (`build :: proc(_run: afkd.Run)`), a binding
//! (`handler := proc(x: int) { }`), a key with a colon (`on_done: proc(run: afkd.Run),`), a
//! proc in a list (`tools [ proc(x: int) { } ]`), a name that ends in `proc` (`my_proc(x: int)`).
//!
//! The import is a hit when its fence holds no `afkd.` followed by an uppercase letter that
//! stands alone, not after a letter, a digit, `_` or `.`: `afkd.Run` is a use, `afkd_board.Card`
//! and `app.afkd.sh` are not. An `import "afkd"` in prose, outside a fence, is no hit.

mod common;

use std::path::Path;

use common::{tracked, REPO_ROOT};

/// The names a `proc(` may follow without being a slot head: the keywords that take an
/// expression.
const KEYWORDS: &[&str] = &["return", "and", "or", "not", "in", "else", "if"];

/// The import a fence needs only for the types its slots no longer write.
const IMPORT: &str = r#"import "afkd""#;

/// The prefix of a type `afkd` exports, as `afkd.Run`.
const TYPE_PREFIX: &str = "afkd.";

/// Whether `c` may be in a key.
fn is_key_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
}

/// Whether the text before `proc(` on its line, `prefix`, ends in a slot's key and the space
/// between the two.
fn follows_a_key(prefix: &str) -> bool {
    let named = prefix.trim_end_matches([' ', '\t']);
    if named.len() == prefix.len() {
        return false;
    }
    let key_start = named
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_key_char(c))
        .last()
        .map_or(named.len(), |(at, _)| at);
    let key = &named[key_start..];
    let starts_as_a_name = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    let stands_alone = named[..key_start]
        .chars()
        .next_back()
        .is_none_or(|c| matches!(c, ' ' | '\t' | '`' | '{' | ';'));
    starts_as_a_name && stands_alone && !KEYWORDS.contains(&key)
}

/// Whether the parameter list that starts `after_open`, the text after its `(`, writes a type:
/// holds a `:` before the `)` that closes it. A list that never closes holds none.
fn list_writes_a_type(after_open: &str) -> bool {
    let mut depth = 1_usize;
    let mut typed = false;
    for c in after_open.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return typed;
                }
            }
            ':' => typed = true,
            _ => {}
        }
    }
    false
}

/// The byte offsets in `text` of each `proc(` that heads a slot written in place and writes a
/// parameter's type.
fn slot_heads(text: &str) -> Vec<usize> {
    text.match_indices("proc(")
        .filter_map(|(at, head)| {
            let line_start = text[..at].rfind('\n').map_or(0, |n| n + 1);
            (follows_a_key(&text[line_start..at]) && list_writes_a_type(&text[at + head.len()..]))
                .then_some(at)
        })
        .collect()
}

/// Whether `body` names a type of `afkd`: an `afkd.` and an uppercase letter that stand alone.
fn names_an_afkd_type(body: &str) -> bool {
    body.match_indices(TYPE_PREFIX).any(|(at, _)| {
        let alone = body[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        let typed = body[at + TYPE_PREFIX.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase());
        alone && typed
    })
}

/// The bodies of the fences in `text`, each with its byte offset in `text`. A line whose
/// trimmed text starts with three backticks opens a fence, and while one is open a line whose
/// trimmed text is exactly three backticks closes it; a fence the text ends in is a fence too.
fn fence_bodies(text: &str) -> Vec<(usize, &str)> {
    let mut bodies = Vec::new();
    let mut open: Option<usize> = None;
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        match open {
            None if trimmed.starts_with("```") => open = Some(line_start + line.len()),
            Some(body_start) if trimmed == "```" => {
                bodies.push((body_start, &text[body_start..line_start]));
                open = None;
            }
            _ => {}
        }
        line_start += line.len();
    }
    if let Some(body_start) = open {
        bodies.push((body_start, &text[body_start..]));
    }
    bodies
}

/// The byte offsets in `text` of the `import "afkd"` of each fence that names no type of
/// `afkd`.
fn bare_afkd_imports(text: &str) -> Vec<usize> {
    fence_bodies(text)
        .into_iter()
        .filter_map(|(start, body)| {
            let import = body.find(IMPORT)?;
            (!names_an_afkd_type(body)).then_some(start + import)
        })
        .collect()
}

/// Every tracked path that is a `README.md`.
fn readmes() -> Vec<String> {
    tracked()
        .into_iter()
        .filter(|path| path == "README.md" || path.ends_with("/README.md"))
        .collect()
}

/// The line of `text` that holds byte offset `at`, and its 1-based number.
fn line_at(text: &str, at: usize) -> (usize, &str) {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
    (text[..at].matches('\n').count() + 1, &text[start..end])
}

/// The text of `path` under the repository root, or `None` for a file with none to read: one
/// deleted in the working tree but not yet from the index, or a binary (an image, a font).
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

/// The `path:line: text` of each README line `scan` finds a hit on.
fn readme_hits(scan: fn(&str) -> Vec<usize>) -> Vec<String> {
    let all = readmes();
    for expected in ["@afkd/trello/README.md", "@afkd/web_top/fixtures/README.md"] {
        assert!(
            all.iter().any(|path| path == expected),
            "the walk found {} READMEs but not {expected}: it is not reaching the tree",
            all.len()
        );
    }
    let mut found = Vec::new();
    for path in &all {
        let Some(text) = read(path) else { continue };
        for at in scan(&text) {
            let (number, line) = line_at(&text, at);
            found.push(format!("{path}:{number}: {}", line.trim()));
        }
    }
    found
}

#[test]
fn no_readme_slot_head_writes_a_type() {
    let found = readme_hits(slot_heads);
    assert!(
        found.is_empty(),
        "{} slot heads write a parameter's type; write the head with the names alone, as \
         `on_run proc(run, …)` (reference §10.3, https://afkd.sh/docs/reference/#103-slots):\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn no_readme_fence_imports_afkd_unnamed() {
    let found = readme_hits(bare_afkd_imports);
    assert!(
        found.is_empty(),
        "{} fences import afkd and name nothing from it; drop the import, which no `afkd.` in \
         the fence uses:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn a_slot_head_that_writes_a_type_is_a_hit() {
    for text in [
        "  on_run proc(run: afkd.Run) {",
        "  on_done proc(run, card: trello.Card, outcome) {",
        "| `on_claim proc(workspace: linear.Workspace, issue: linear.Issue)` | once |",
        "(`on_run proc(run: afkd.Run, bot: telegram.Bot, update:\ntelegram.Update)`)",
        "svc :: service(manual) { on_run proc(run: afkd.Run) { $ true } }",
        "  pick proc(xs: list[map[str, int]]) {",
        "\ton_run\tproc(run: afkd.Run) {",
        "a; on_run proc(run: afkd.Run) {",
    ] {
        assert_eq!(slot_heads(text).len(), 1, "{text}");
    }
}

#[test]
fn a_wrapped_head_is_reported_on_the_line_of_its_proc() {
    let text =
        "Since 0.8.0\n(`on_run proc(run: afkd.Run, bot: telegram.Bot, update:\ntelegram.Update)`)";
    let at = slot_heads(text)[0];
    assert_eq!(line_at(text, at).0, 2);
    let text = "(`on_run proc(run: afkd.Run, bot: telegram.Bot, update:\ntelegram.Update)`)";
    assert_eq!(line_at(text, slot_heads(text)[0]).0, 1);
}

#[test]
fn two_typed_heads_on_two_lines_are_two_hits() {
    let text = "  on_run proc(run: afkd.Run) {\n  on_done proc(run: afkd.Run, outcome) {";
    assert_eq!(slot_heads(text).len(), 2, "{text}");
}

#[test]
fn a_slot_head_of_names_alone_and_what_is_no_slot_head_are_no_hits() {
    for text in [
        "  on_run proc(run, workspace, issue) {",
        "  on_start proc() {",
        "  on_run proc(_run) {",
        "build :: proc(_run: afkd.Run) {",
        "  on_done: proc(run: afkd.Run),",
        "handler := proc(x: int) { }",
        "  return proc(x: int) -> int { x }",
        "  tools [ proc(x: int) { } ]",
        "my_proc(x: int)",
        "  on_run build",
        "  on_run proc(run: afkd.Run",
        "Run `proc(x: int)` as a slot",
        "A_run proc(run: afkd.Run) {",
    ] {
        assert!(
            slot_heads(text).is_empty(),
            "{text}: {:?}",
            slot_heads(text)
        );
    }
}

/// A `conf` fence around `body`.
fn fence(body: &str) -> String {
    format!("```conf\n{body}\n```\n")
}

#[test]
fn a_fence_that_imports_afkd_and_names_nothing_from_it_is_a_hit() {
    for body in [
        "import \"afkd\"\nsvc :: service(manual) {\n  on_run proc(run) { $ true }\n}",
        "import \"core\"; import \"afkd\"\nsvc :: service(manual) { on_run proc(run) { $ true } }",
        "import \"afkd\"\nimport \"afkd_board\"\nx :: afkd_board.Card",
        "import \"afkd\"\nurl := \"https://app.afkd.sh\"",
    ] {
        let text = fence(body);
        assert_eq!(bare_afkd_imports(&text).len(), 1, "{text}");
    }
}

#[test]
fn a_hit_import_is_reported_at_the_import() {
    let text = fence("import \"core\"\nimport \"afkd\"");
    let at = bare_afkd_imports(&text)[0];
    assert_eq!(line_at(&text, at), (3, r#"import "afkd""#));
}

#[test]
fn only_the_fence_that_names_no_type_is_a_hit() {
    let first = fence("import \"afkd\"\nsvc :: service(manual) { on_run proc(run) { $ true } }");
    let second = fence("import \"afkd\"\nbuild :: proc(run: afkd.Run) { }");
    let text = format!("{first}prose between\n{second}");
    assert_eq!(bare_afkd_imports(&text), vec![first.find(IMPORT).unwrap()]);
}

#[test]
fn a_fence_that_uses_the_import_and_an_import_outside_a_fence_are_no_hits() {
    for text in [
        fence("import \"afkd\"\nbuild :: proc(_run: afkd.Run) { }"),
        fence("import \"@afkd/linear\"\nsvc :: service(manual) { on_run proc(run) { $ true } }"),
        "Write `import \"afkd\"` first.\nimport \"afkd\"\n".to_owned(),
    ] {
        assert!(
            bare_afkd_imports(&text).is_empty(),
            "{text}: {:?}",
            bare_afkd_imports(&text)
        );
    }
}
