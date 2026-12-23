//! Holds `afkd-plugin.toml` to the vocabulary this crate reads, so the manifest afkd types
//! a config against and the code that answers it cannot drift apart.
//!
//! The crate has no TOML dependency, so the scan below reads exactly the shape the manifest
//! is written in: `[[table]]` headers, and `key = value` lines, each value kept as written,
//! bar `doc`, which `checks/` holds to its rule.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::actions::Action;
use crate::plugin::KIND;
use crate::settings::SETTINGS;
use crate::site::Site;
use crate::wire::IssueFields;

const MANIFEST: &str = include_str!("../afkd-plugin.toml");

/// One table of the manifest: its header (`""` for the top level) and its keys, each with
/// its value as written (`"issue"`, `true`, `"list[str]"`).
type Table = (String, BTreeMap<String, String>);

/// A table and the tables written under it: a `[[kind.slot]]` and its `[[kind.slot.param]]`s.
type Group = (BTreeMap<String, String>, Vec<BTreeMap<String, String>>);

/// Scan the manifest into its tables, in order.
fn tables(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![(String::new(), BTreeMap::new())];
    for line in text
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
    {
        if let Some(header) = line.strip_prefix("[[").and_then(|l| l.strip_suffix("]]")) {
            tables.push((header.to_string(), BTreeMap::new()));
        } else if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "doc" {
                continue;
            }
            let table = &mut tables.last_mut().unwrap().1;
            table.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    tables
}

/// The tables under `header`, in order.
fn named<'a>(tables: &'a [Table], header: &str) -> Vec<&'a BTreeMap<String, String>> {
    tables
        .iter()
        .filter(|(h, _)| h == header)
        .map(|(_, table)| table)
        .collect()
}

/// Each `parent` table with the `child` tables written under it, in order.
fn grouped(tables: &[Table], parent: &str, child: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut open = false;
    for (header, t) in tables {
        if header == parent {
            groups.push((t.clone(), Vec::new()));
            open = true;
        } else if header == child && open {
            groups.last_mut().unwrap().1.push(t.clone());
        } else {
            open = false;
        }
    }
    groups
}

/// A table as written from `pairs`, each value already spelled as TOML.
fn table(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `s` as a TOML basic string.
fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

/// A table declaring `name` of type `ty`, with `extra`.
fn typed(name: &str, ty: &str, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut t = table(extra);
    t.insert("name".into(), quoted(name));
    t.insert("type".into(), quoted(ty));
    t
}

/// The manifest's top level carries the plugin's fixed fields, at protocol 2, and builds
/// nothing: the release ships the crate's binary finished.
#[test]
fn the_manifest_names_the_plugin_and_its_finished_binary() {
    let tables = tables(MANIFEST);
    let top = &tables[0].1;
    for (key, value) in [
        ("name", "@afkd/jira"),
        ("shape", "provider"),
        ("source", "https://github.com/afkd-sh/afkd-plugins"),
        ("exec", env!("CARGO_PKG_NAME")),
        ("version", env!("CARGO_PKG_VERSION")),
    ] {
        assert_eq!(top[key], quoted(value), "{key}");
    }
    assert_eq!(top["proto"], crate::wire::PROTO.to_string());
    assert!(!top.contains_key("build"), "{top:?}");
    assert!(named(&tables, "enum").is_empty(), "no enum");
}

/// The one `[[struct]]` is `jira.Site`, its token secret, with the fields a site is read
/// from and written as.
#[test]
fn the_struct_is_the_site_an_action_reaches() {
    let tables = tables(MANIFEST);
    assert_eq!(
        grouped(&tables, "struct", "struct.field"),
        [(
            table(&[("name", "\"Site\"")]),
            vec![
                typed("url", "str", &[]),
                typed("email", "str", &[]),
                typed("token", "str", &[("secret", "true")]),
            ]
        )]
    );
    let site = Site::new("https://a.example", "a@b".into(), "t".into()).unwrap();
    let written = site.value();
    assert_eq!(
        written.as_object().unwrap().keys().collect::<BTreeSet<_>>(),
        BTreeSet::from([&"url".into(), &"email".into(), &"token".into()])
    );
    assert_eq!(Site::from_arg("x", Some(&written)), Ok(site));
}

/// Whether `value` has the JSON shape afkd reads a handle field of type `ty` from.
fn shaped(value: &Value, ty: &str) -> bool {
    if let Some(inner) = ty.strip_suffix('?') {
        return value.is_null() || shaped(value, inner);
    }
    match ty {
        "str" => value.is_string(),
        "list[str]" => value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string)),
        _ => false,
    }
}

/// The one `[[handle]]` declares exactly the fields the code sends, a rich issue's and a bare
/// one's alike, each in the JSON shape of its declared type, and never `id` or `key`.
#[test]
fn every_declared_handle_field_is_sent_with_its_declared_type() {
    let rich = IssueFields {
        project: "OPS".into(),
        title: "修复 the retry storm 🚨".into(),
        url: "https://acme.atlassian.net/browse/OPS-7".into(),
        description: "## 背景".into(),
        status: "To Do".into(),
        kind: "Bug".into(),
        labels: vec!["a".into()],
        priority: Some("High".into()),
        assignee: Some("陳大文".into()),
        parent: Some("OPS-1".into()),
    };
    let bare = IssueFields {
        description: String::new(),
        labels: Vec::new(),
        priority: None,
        assignee: None,
        parent: None,
        ..rich.clone()
    };
    let tables = tables(MANIFEST);
    let handles = grouped(&tables, "handle", "handle.field");
    let [(handle, fields)] = handles.as_slice() else {
        panic!("{handles:?}");
    };
    assert_eq!(handle["name"], "\"Issue\"");
    let declared: BTreeSet<&str> = fields.iter().map(|f| f["name"].trim_matches('"')).collect();
    assert!(!declared.contains("id") && !declared.contains("key"));
    for value in [rich, bare] {
        let value = serde_json::to_value(value).unwrap();
        let value = value.as_object().unwrap();
        assert_eq!(
            value.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            declared
        );
        for field in fields {
            let name = field["name"].trim_matches('"');
            let ty = field["type"].trim_matches('"');
            assert!(shaped(&value[name], ty), "{name} is not a {ty}");
        }
    }
}

/// The one `[[kind]]` is the main trigger, claiming one issue per run, with the settings the
/// code reads and the four slots afkd runs, each passed the site and the issue.
#[test]
fn the_kind_is_the_main_claiming_trigger_with_every_setting_typed() {
    let tables = tables(MANIFEST);
    assert_eq!(
        named(&tables, "kind"),
        [&table(&[
            ("name", &quoted(KIND)),
            ("role", "\"trigger\""),
            ("main", "true"),
            ("claims", "true"),
        ])]
    );
    let want: Vec<BTreeMap<String, String>> = SETTINGS
        .iter()
        .map(|(name, ty, extra)| typed(name, ty, extra))
        .collect();
    let settings: Vec<BTreeMap<String, String>> = named(&tables, "kind.setting")
        .into_iter()
        .cloned()
        .collect();
    assert_eq!(settings, want);
    // `on_claim` is run before any run exists, and only a post slot gets the outcome.
    let slot = |name: &str, when: Option<&str>| {
        let mut t = table(&[("name", &quoted(name))]);
        let mut params = Vec::new();
        if when != Some("pre") {
            params.push(typed("run", "afkd.Run", &[]));
        }
        params.push(typed("site", "Site", &[]));
        params.push(typed("issue", "Issue", &[]));
        if let Some(when) = when {
            t.insert("when".into(), quoted(when));
            if when == "post" {
                params.push(typed("outcome", "afkd.Outcome", &[]));
            }
        }
        (t, params)
    };
    assert_eq!(
        grouped(&tables, "kind.slot", "kind.slot.param"),
        [
            slot("on_run", None),
            slot("on_claim", Some("pre")),
            slot("on_done", Some("post")),
            slot("on_fail", Some("post")),
        ]
    );
}

/// The `[[action]]`s are the ones the code does, each with its parameters in order, all
/// required, and none returns anything.
#[test]
fn the_actions_are_the_ones_the_code_does() {
    let tables = tables(MANIFEST);
    let declared = grouped(&tables, "action", "action.param");
    let want: Vec<Group> = Action::ALL
        .into_iter()
        .map(|action| {
            let params = [
                ("site", "Site"),
                ("issue", "Issue"),
                (action.param(), "str"),
            ];
            (
                table(&[("name", &quoted(action.name()))]),
                params
                    .iter()
                    .map(|(name, ty)| typed(name, ty, &[("required", "true")]))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(declared, want);
}

/// A plugin's kinds, actions, handle types and structs share one namespace (reference
/// §13.3), so no name is declared twice across them.
#[test]
fn no_kind_action_handle_or_struct_shares_a_name() {
    let tables = tables(MANIFEST);
    let mut names: Vec<&str> = ["handle", "kind", "action", "struct"]
        .iter()
        .flat_map(|header| named(&tables, header))
        .map(|t| t["name"].as_str())
        .collect();
    let all = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), all, "{names:?}");
}
