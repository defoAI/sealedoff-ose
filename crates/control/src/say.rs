// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes every text that describes the table: the help, the guide's tables and the JSON schemas.
//!
//! Nothing of this is written by hand anywhere else, so what an assistant reads can't differ from
//! what is accepted.
//!
//! The parts:
//! - [`changes_schema`] and [`show_schema`]: the JSON schemas of the requests.
//! - The functions that end in `_table`: the tables of the guide, in Markdown.
//! - [`help`]: the help for one change in a shell.
//!
//! Where it fits:
//! - Called by `crates/ask/src/tool/`: `mod.rs` fills in `GUIDE.md` and prints the help, and
//!   `mcp.rs` describes its tools with the schemas.
//! - The words come from `table.rs`, and those about refusals from `code.rs`.

use crate::table::{Change, Field, Kind, CHANGES, NO_IS_STRICTER, SETTINGS, SHOWS, WINDOW_ONLY};
use serde_json::{json, Map, Value};
use std::fmt::Write;

/// Returns the values that a field of kind `k` takes, in words.
fn values(k: Kind) -> String {
    match k {
        Kind::Choice(all) => all.join(", "),
        Kind::YesNo => "true, false".into(),
        Kind::Websites | Kind::Ids => "a list".into(),
        Kind::Answers | Kind::Firewall => "an object".into(),
        Kind::File => "a whole path".into(),
        Kind::Name | Kind::Words | Kind::Space | Kind::Id | Kind::Website | Kind::Place => {
            "text".into()
        }
    }
}

/// Returns the JSON schema of field `f`.
fn schema_of(f: &Field) -> Value {
    let mut v = match f.kind {
        Kind::Choice(all) => json!({"type": "string", "enum": all}),
        Kind::YesNo => json!({"type": "boolean"}),
        Kind::Websites | Kind::Ids => {
            json!({"type": "array", "items": {"type": "string"}, "maxItems": crate::table::MAX_WEBSITES})
        }
        Kind::Answers => json!({"type": "object", "additionalProperties": {"type": "string"}}),
        Kind::Firewall => json!({"type": "object"}),
        Kind::Name
        | Kind::Words
        | Kind::Space
        | Kind::Id
        | Kind::Website
        | Kind::Place
        | Kind::File => json!({"type": "string"}),
    };
    if let Some(o) = v.as_object_mut() {
        o.insert("description".into(), f.does.into());
    }
    v
}

/// Returns the JSON schema of what `plan`, `do` and `ask` take.
///
/// All changes share one flat object. Which fields belong to which change is not in the schema's
/// form but in the description of `change`; a field given to the wrong change is refused by name.
pub fn changes_schema() -> Value {
    let mut fields = Map::new();
    let names: Vec<&str> = CHANGES.iter().map(|c| c.name).collect();
    fields.insert(
        "change".into(),
        json!({"type": "string", "enum": names, "description": changes_in_short()}),
    );
    // Each field appears once. Where two changes describe the same field differently, the first
    // description is used.
    for c in CHANGES {
        for f in c.fields() {
            if !fields.contains_key(f.name) {
                fields.insert(f.name.into(), schema_of(f));
            }
        }
    }
    json!({
        "type": "object",
        "properties": {"changes": {
            "type": "array", "minItems": 1, "maxItems": crate::table::MAX_CHANGES,
            "items": {"type": "object", "properties": fields, "required": ["change"], "additionalProperties": false},
        }},
        "required": ["changes"],
        "additionalProperties": false,
    })
}

/// Returns the JSON schema of what `show` takes. As with the changes, the fields that go with each
/// thing are in the description of `what`.
pub fn show_schema() -> Value {
    let mut fields = Map::new();
    let all: Vec<&str> = SHOWS.iter().map(|s| s.what).collect();
    let mut says = String::new();
    for s in SHOWS {
        let with: Vec<&str> = s.needs.iter().map(|f| f.name).collect();
        let _ = match with.is_empty() {
            true => write!(says, "{}: {}. ", s.what, s.does),
            false => write!(says, "{} (with {}): {}. ", s.what, with.join(", "), s.does),
        };
    }
    fields.insert(
        "what".into(),
        json!({"type": "string", "enum": all, "description": says.trim_end()}),
    );
    for f in SHOWS.iter().flat_map(|s| s.needs) {
        if !fields.contains_key(f.name) {
            fields.insert(f.name.into(), schema_of(f));
        }
    }
    json!({"type": "object", "properties": fields, "required": ["what"], "additionalProperties": false})
}

/// Returns the names of the fields that change `c` takes, with a `?` after each that may be left
/// out.
fn takes(c: &Change) -> String {
    let mut out: Vec<String> = c.needs.iter().map(|f| f.name.to_string()).collect();
    out.extend(c.takes.iter().map(|f| format!("{}?", f.name)));
    if c.settings {
        out.push("any setting?".into());
    }
    out.join(", ")
}

/// Returns the sentence that says that `c` must be the only change in its list, or nothing.
fn by_itself(c: &Change) -> &'static str {
    match c.alone {
        true => " In a list of its own.",
        false => "",
    }
}

/// Returns every change with its fields on a line of its own, and the names of the settings on the
/// last. It is the description of `change` in the schema.
fn changes_in_short() -> String {
    let mut s = String::new();
    for c in CHANGES {
        let _ = writeln!(
            s,
            "{} ({}): {}{} Needs a yes: {}.",
            c.name,
            takes(c),
            c.does,
            by_itself(c),
            c.yes.says()
        );
    }
    let settings: Vec<&str> = SETTINGS.iter().map(|f| f.name).collect();
    let _ = write!(s, "The settings: {}.", settings.join(", "));
    s
}

/// Returns the guide's table of changes.
pub fn changes_table() -> String {
    let mut s = String::from("| Change | Fields (`?`: may be left out) | What it does | Needs a yes |\n|---|---|---|---|\n");
    for c in CHANGES {
        let _ = writeln!(
            s,
            "| `{}` | {} | {}{} | {} |",
            c.name,
            takes(c),
            c.does,
            by_itself(c),
            c.yes.says()
        );
    }
    s
}

/// Returns the guide's table of a Space's settings.
pub fn settings_table() -> String {
    let mut s =
        String::from("| Setting | Values, the strictest first | What it says |\n|---|---|---|\n");
    for f in SETTINGS {
        // For these settings *no* is the stricter value, and the strictest stands first.
        let v = match NO_IS_STRICTER.contains(&f.name) {
            true => "false, true".into(),
            false => values(f.kind),
        };
        let _ = writeln!(s, "| `{}` | {v} | {} |", f.name, f.does);
    }
    s
}

/// Returns the guide's table of the other fields that take one of a few values, such as the kind,
/// the colour and the symbol. The settings have a table of their own.
pub fn choices_table() -> String {
    let mut s = String::from("| Field | Values |\n|---|---|\n");
    let mut said: Vec<&str> = SETTINGS.iter().map(|f| f.name).collect();
    for f in CHANGES.iter().flat_map(|c| c.fields()) {
        if matches!(f.kind, Kind::Choice(_)) && !said.contains(&f.name) {
            said.push(f.name);
            let _ = writeln!(s, "| `{}` | {} |", f.name, values(f.kind));
        }
    }
    s
}

/// Returns the guide's table of what can be shown.
pub fn shows_table() -> String {
    let mut s = String::from("| `what` | With | Shows |\n|---|---|---|\n");
    for w in SHOWS {
        let with: Vec<String> = w.needs.iter().map(|f| format!("`{}`", f.name)).collect();
        let _ = writeln!(s, "| `{}` | {} | {} |", w.what, with.join(", "), w.does);
    }
    s
}

/// Returns the guide's table of what only the user can do, and where.
pub fn window_table() -> String {
    let mut s = String::from("| Only the person | Where |\n|---|---|\n");
    for (_, what, place) in WINDOW_ONLY {
        let _ = writeln!(s, "| {what} | {place} |");
    }
    s
}

/// Returns the guide's table of all codes.
pub fn codes_table() -> String {
    let mut s = String::from("| Code | Means | Next |\n|---|---|---|\n");
    for c in crate::Code::ALL {
        let _ = writeln!(s, "| `{}` | {} | {} |", c.as_str(), c.says(), c.next());
    }
    s
}

/// Returns the help for change `c` in a shell: how it is typed, what it does, when it needs a yes,
/// and its switches.
pub fn help(c: &Change) -> String {
    let mut form = format!("sealedoff-ask plan|do|ask {}", c.name);
    for f in c.needs {
        let _ = write!(form, " <{}>", f.name);
    }
    let mut s = format!(
        "{form} [switches]\n\n  {}{}\n  Needs a yes: {}.\n",
        c.does,
        by_itself(c),
        c.yes.says()
    );
    if c.fields().next().is_some() {
        s.push('\n');
    }
    for f in c.fields() {
        // In a shell, some values are written differently from JSON.
        let shell = match f.kind {
            Kind::YesNo => "yes, no".into(),
            Kind::Websites | Kind::Ids => "a,b,c".into(),
            Kind::Answers => "id=answer, once for each".into(),
            k => values(k),
        };
        let _ = writeln!(
            s,
            "  --{:<20} {} ({shell})",
            f.name.replace('_', "-"),
            f.does
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names in the table keep to one form: small letters, with `-` in changes and values and
    /// `_` in fields. No change has a field twice.
    #[test]
    fn names_are_made_by_the_rules() {
        let snake = |s: &str| s.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        let kebab = |s: &str| s.chars().all(|c| c.is_ascii_lowercase() || c == '-');
        for c in CHANGES {
            assert!(kebab(c.name) && c.name.contains('-'), "{}", c.name);
            for f in c.fields() {
                assert!(snake(f.name), "{}", f.name);
                if let Kind::Choice(all) = f.kind {
                    assert!(all.iter().all(|v| kebab(v)), "{}", f.name);
                }
            }
            let mut names: Vec<_> = c.fields().map(|f| f.name).collect();
            names.sort();
            let n = names.len();
            names.dedup();
            assert_eq!(n, names.len(), "{} has a field twice", c.name);
        }
    }

    /// No field asks for a password or another secret.
    #[test]
    fn nothing_takes_a_secret() {
        let all = format!("{}{}", changes_schema(), show_schema()).to_lowercase();
        for f in CHANGES.iter().flat_map(|c| c.fields()).map(|f| f.name) {
            for bad in [
                "password",
                "secret",
                "passphrase",
                "recovery",
                "token",
                "key",
            ] {
                assert!(!f.contains(bad) || f == "security_keys", "{f}");
            }
        }
        assert!(!all.contains("\"password\""));
    }

    /// A field's name means the same kind of value in every change, because the schema holds each
    /// name only once.
    #[test]
    fn one_name_one_kind() {
        let mut seen: std::collections::BTreeMap<&str, Kind> = Default::default();
        for f in CHANGES.iter().flat_map(|c| c.fields()) {
            assert_eq!(*seen.entry(f.name).or_insert(f.kind), f.kind, "{}", f.name);
        }
    }

    /// Words that the app avoids towards the user are not used towards assistants either.
    #[test]
    fn plain_words() {
        let all = format!(
            "{}{}{}{}{}",
            changes_table(),
            settings_table(),
            shows_table(),
            window_table(),
            codes_table()
        );
        for bad in [
            " VM",
            "volume",
            "allowlist",
            "verdict",
            "chain",
            " sealed ",
            " locked Space",
        ] {
            assert!(!all.contains(bad), "{bad}");
        }
    }
}
