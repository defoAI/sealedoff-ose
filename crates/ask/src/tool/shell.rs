// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Turns a command typed in a shell into the request that the app understands.
//!
//! Only the form is settled here: which word belongs to which field, and how a list or a yes is
//! written. Whether the values are allowed is checked by `sealedoff_control::parse`, in the same
//! way for a shell, an assistant's tools and the app. So a value that does not fit is passed on as
//! it was typed.
//!
//! How it works:
//! 1. The first word names what to show, or the change.
//! 2. Words without a switch fill the fields that are needed, in the table's order.
//! 3. A switch such as `--copying-out block` or `--copying-out=block` fills the field of that name.
//!
//! Where it fits:
//! - Called by `run` in `mod.rs`, which hands the request on to `answer`.
//! - The names and kinds of the fields come from the table in `crates/control/src/table.rs`.

use sealedoff_control::table::{Change, Field, Kind, CHANGES, SHOWS};
use sealedoff_control::{parse, Code, Refusal};
use serde_json::{json, Map, Value};
use std::io::Read;

/// Returns the word `s` as the JSON value that field `f` takes: a yes or no as a boolean, a list
/// with commas as an array, anything else as text.
fn given(f: &Field, s: &str) -> Value {
    match f.kind {
        Kind::YesNo => match s {
            "yes" | "true" | "on" => json!(true),
            "no" | "false" | "off" => json!(false),
            _ => json!(s),
        },
        Kind::Ids | Kind::Websites => json!(s
            .split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()),
        // What is no JSON is passed on as text, and refused with the field's name.
        Kind::Firewall => serde_json::from_str(s).unwrap_or(json!(s)),
        _ => json!(s),
    }
}

/// Reads `args` into `out`: words without a switch in the order of `needs`, and `--name value` or
/// `--name=value` by name.
///
/// `find` looks a field up by its name, and `all` holds every name there is, for the refusal. Fails
/// if there is a word too many, an unknown switch, or a switch without its value.
fn fields(
    needs: &[Field],
    find: &dyn Fn(&str) -> Option<&'static Field>,
    all: &[&'static str],
    args: &[String],
    out: &mut Map<String, Value>,
) -> Result<(), Refusal> {
    let mut plain = needs.iter();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        // A word without a switch goes to the next needed field.
        let Some(switch) = a.strip_prefix("--") else {
            let f = plain
                .next()
                .ok_or_else(|| Refusal::unknown(a).choose(all.iter().copied()))?;
            out.insert(f.name.into(), given(f, a));
            continue;
        };
        // A switch: its value follows after `=`, or is the next word.
        let (name, joined) = match switch.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (switch, None),
        };
        let name = name.replace('-', "_");
        let Some(f) = find(&name) else {
            let mut r = Refusal::unknown(&name);
            r.meant = parse::field_meant(&name, all);
            return Err(r.choose(all.iter().copied()));
        };
        let v = joined
            .or_else(|| args.next().cloned())
            .ok_or_else(|| Refusal::from(Code::Missing).field(f.name))?;
        // Answers come one at a time as `id=answer`, and are collected in one object.
        if f.kind == Kind::Answers {
            let (k, v) = v
                .split_once('=')
                .ok_or_else(|| Refusal::from(Code::WrongValue).field(f.name))?;
            let all = out.entry(f.name).or_insert_with(|| json!({}));
            if let Some(o) = all.as_object_mut() {
                o.insert(k.into(), json!(v));
            }
        } else {
            out.insert(f.name.into(), given(f, &v));
        }
    }
    Ok(())
}

/// Turns `show <what> …` into a request. An unknown `what` is passed on, so that the table's own
/// check refuses it.
pub fn show(args: &[String]) -> Result<Value, Refusal> {
    let mut o = Map::new();
    let what = args.first().ok_or_else(|| {
        Refusal::from(Code::Missing)
            .field("what")
            .choose(SHOWS.iter().map(|s| s.what))
    })?;
    o.insert("what".into(), json!(what));
    if let Some(row) = SHOWS.iter().find(|s| s.what == what) {
        let all: Vec<&'static str> = row.needs.iter().map(|f| f.name).collect();
        let find = |n: &str| row.needs.iter().find(|f| f.name == n);
        fields(
            row.needs,
            &find,
            &all,
            args.get(1..).unwrap_or_default(),
            &mut o,
        )?;
    }
    Ok(Value::Object(o))
}

/// Turns a change, or a list of changes, into a request.
///
/// Three forms are taken: a change with its fields, as in `set-space work --internet none`; the
/// request or its list as JSON in the first word; and `-`, which reads that JSON from `stdin`.
/// Fails if the JSON can't be read or a switch is wrong. An unknown change is passed on, so that
/// the table's own check refuses it.
pub fn changes(args: &[String], stdin: &mut dyn Read) -> Result<Value, Refusal> {
    let first = args.first().ok_or_else(|| {
        Refusal::from(Code::Missing)
            .field("change")
            .choose(CHANGES.iter().map(|c| c.name))
    })?;
    let text = match first.as_str() {
        "-" => {
            let mut s = String::new();
            // No more is read than one message to the app can hold.
            Read::take(stdin, sealedoff_control::frame::MAX_FRAME as u64)
                .read_to_string(&mut s)
                .map_err(|_| Refusal::from(Code::NotUnderstood))?;
            Some(s)
        }
        s if s.trim_start().starts_with(['{', '[']) => Some(s.to_string()),
        _ => None,
    };
    // JSON is either the whole request or only its list.
    if let Some(text) = text {
        let v: Value =
            serde_json::from_str(&text).map_err(|_| Refusal::from(Code::NotUnderstood))?;
        return Ok(if v.is_array() {
            json!({ "changes": v })
        } else {
            v
        });
    }
    // A change as words. Its fields are read only if the table has a change of that name.
    let mut o = Map::new();
    o.insert("change".into(), json!(first));
    if let Some(c) = Change::find(first) {
        let all: Vec<&'static str> = c.fields().map(|f| f.name).collect();
        fields(
            c.needs,
            &|n| c.field(n),
            &all,
            args.get(1..).unwrap_or_default(),
            &mut o,
        )?;
    }
    Ok(json!({ "changes": [o] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits a command into words, as a shell would.
    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(Into::into).collect()
    }
    /// Returns the request made from the command `s`.
    fn c(s: &str) -> Value {
        changes(&a(s), &mut std::io::empty()).unwrap()
    }

    /// Typed commands and lists as JSON give the same request as one written by hand.
    #[test]
    fn a_command_is_the_request() {
        assert_eq!(
            c("set-space work --internet listed --websites a.org,b.org --sound no"),
            json!({"changes": [{"change": "set-space", "space": "work", "internet": "listed",
                "websites": ["a.org", "b.org"], "sound": false}]})
        );
        assert_eq!(
            c("set-space work --copying-out=block"),
            c("set-space --space work --copying_out block")
        );
        assert_eq!(
            c("add-space-file /a/b.sealedoff --answers city=Rome --answers day=1"),
            json!({"changes": [{"change": "add-space-file", "file": "/a/b.sealedoff",
                "answers": {"city": "Rome", "day": "1"}}]})
        );
        assert_eq!(
            show(&a("reach work a.org")).unwrap(),
            json!({"what": "reach", "space": "work", "website": "a.org"})
        );
        let list = r#"[{"change":"check-updates"}]"#;
        assert_eq!(
            changes(&["-".into()], &mut list.as_bytes()).unwrap(),
            json!({"changes": [{"change": "check-updates"}]})
        );
    }

    /// A refusal of a wrong switch names the right one.
    #[test]
    fn a_wrong_switch_is_told_the_right_one() {
        let r = changes(&a("set-space work --copy-out ask"), &mut std::io::empty()).unwrap_err();
        assert_eq!(r.meant.as_deref(), Some("copying_out"));
        assert!(
            changes(&a("set-space work --internet"), &mut std::io::empty())
                .unwrap_err()
                .is(Code::Missing)
        );
        // An unknown change, or one that only the user can make, is refused by the table's own
        // check.
        let v = c("make-persona Lena");
        assert!(sealedoff_control::changes(&v).unwrap_err()[0].is(Code::WindowOnly));
    }
}
