// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves SealedOff as an assistant's tools, over the Model Context Protocol (MCP).
//!
//! Messages are JSON, one on each line, read from standard input and answered on standard output.
//! Two generations of the protocol are answered: 2025-11-25 and the versions before it, which begin
//! with `initialize`, and 2026-07-28, which has no opening message.
//!
//! The app is reached only by the first call that needs it, not when the assistant starts this
//! program. So opening an assistant does not ask the user for Touch ID.
//!
//! How it works:
//! 1. [`serve`] starts a thread that reads messages and puts them in a queue. It handles a
//!    cancellation itself, at once, because the main thread may be waiting for the user.
//! 2. The main thread takes one message after another and answers it ([`one`]).
//! 3. Both threads share [`Now`], which holds the call being worked on. To cancel that call, the
//!    reading thread closes its connection to the app, which takes the question off the screen.
//!
//! Where it fits:
//! - Started by `run` in `mod.rs` for `sealedoff-ask mcp`. A call is answered by `answer` and
//!   `no_connection` there, as a command in a shell is.
//! - The schemas of the tools come from `crates/control/src/say.rs`.

use super::{answer, no_connection, Session};
use sealedoff_control::table::SHOWS;
use sealedoff_control::{say, wire::Verb};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard};

/// The newest version of the protocol, in which every message names its version.
const NEW: &str = "2026-07-28";
/// The versions that begin with `initialize`, the newest first.
const OLD: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The longest line read, in bytes: 1 MiB, more than any request the app accepts.
const MOST_LINE: u64 = 1 << 20;
/// The field of a message's `_meta` that names the protocol's version.
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

/// Locks `m`, even if a thread panicked while it held the lock.
fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What an assistant is told about SealedOff before it sees any tool.
const INSTRUCTIONS: &str =
    "SealedOff keeps apps and files in sealed Spaces on this Mac. These tools \
        look at Spaces and change them for the person whose Mac it is. Call guide \
        once before the first change. show and plan change nothing. do makes \
        changes that need no yes; ask shows the person a question on their Mac \
        and waits, so tell them first what you want and why. Connecting and every \
        yes take their Touch ID. Never ask them for a password.";

/// Returns the hints about a tool that the protocol defines for the assistant's program: whether
/// the tool only reads, whether it can take something away, and whether calling it twice does the
/// same as calling it once.
fn hints(read: bool, erases: bool, again: bool) -> Value {
    json!({
        "readOnlyHint": read,
        "destructiveHint": erases,
        "idempotentHint": again,
        "openWorldHint": false,
    })
}

/// Returns the description of one tool as the protocol wants it. `takes` is the schema of its
/// arguments.
fn tool(name: &str, title: &str, does: &str, takes: &Value, hints: Value) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": does,
        "inputSchema": takes,
        "annotations": hints,
    })
}

/// Returns the descriptions of all seven tools, for `tools/list`.
fn tools() -> Value {
    let looks = || hints(true, false, true);
    let none = json!({"type": "object", "additionalProperties": false});
    let code = json!({
        "type": "object",
        "properties": {"code": {"type": "string", "description": "such as AS-501"}},
        "required": ["code"],
        "additionalProperties": false,
    });
    let changes = say::changes_schema();
    let shows: Vec<&str> = SHOWS.iter().map(|s| s.what).collect();
    let show = format!(
        "Show one thing: {}. Changes nothing. The first call of a session asks the \
        person for Touch ID.",
        shows.join(", ")
    );
    let all = vec![
        tool(
            "guide",
            "How to use SealedOff's tools",
            "The whole guide: what a Space is, every change and setting, what needs \
        the person's yes, examples. Read it once before the first change. Asks \
        for nothing.",
            &none,
            looks(),
        ),
        tool(
            "status",
            "Whether SealedOff can be reached",
            "Whether SealedOff is open, whether assistants are turned on, and whether \
        you are connected. Asks for nothing.",
            &none,
            looks(),
        ),
        tool(
            "explain",
            "What a code means",
            "What a refusal's code (AS-…) means and what to do next. Asks for nothing.",
            &code,
            looks(),
        ),
        tool(
            "show",
            "Look at Spaces",
            &show,
            &say::show_schema(),
            looks(),
        ),
        tool(
            "plan",
            "See what changes would do",
            "Say what a list of changes would do and which need the person's yes. \
        Changes nothing. Hand the same list to do or ask.",
            &changes,
            looks(),
        ),
        tool(
            "do",
            "Make changes that need no yes",
            "Make a list of changes, if none needs the person's yes; otherwise nothing \
        is done and the answer says which do.",
            &changes,
            hints(false, false, false),
        ),
        tool(
            "ask",
            "Ask the person, then make changes",
            "Show the person one question with every change in the list, on their Mac, \
        and make them if they say yes with Touch ID. Waits up to two minutes for \
        the answer and a minute more for Touch ID; with a Space file, up to ten minutes. \
        Cancelling it ends the connection. Tell them first what you want and why.",
            &changes,
            hints(false, true, false),
        ),
    ];
    all.into()
}

/// What the reading thread and the working thread share.
#[derive(Default)]
struct Now {
    /// The id of the call being worked on.
    call: Option<Value>,
    /// A handle on the connection that this call waits on, with which the reading thread can end
    /// it.
    hand: Option<UnixStream>,
    /// The ids of cancelled calls, as JSON text. A call is taken out when its turn comes.
    cancelled: BTreeSet<String>,
    /// Whether standard input has ended. The assistant is then gone, and no further call that needs
    /// the app is begun.
    ended: bool,
}

impl Now {
    /// Keeps the handle `h` on the connection that the current call waits on.
    ///
    /// If the call was cancelled or the assistant left while the connection was being made, the
    /// connection is ended at once.
    fn holds(&mut self, h: Option<UnixStream>) {
        self.hand = h;
        let over = self
            .call
            .as_ref()
            .is_some_and(|c| self.cancelled.contains(&c.to_string()));
        if self.ended || over {
            self.let_go();
        }
    }

    /// Ends the connection that the current call waits on, if there is one.
    fn let_go(&self) {
        if let Some(h) = &self.hand {
            let _ = h.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Writes one message to standard output.
fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    // A failed write means that the assistant is gone, so there is nobody left to work for.
    if writeln!(out, "{v}").and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

/// Returns a JSON-RPC error message for request `id`, with the error's number, its text and any
/// details.
fn failed(id: &Value, code: i64, says: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": says});
    if let (Some(d), Some(o)) = (data, e.as_object_mut()) {
        o.insert("data".into(), d);
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

/// Returns this program's name and version, as the protocol wants them.
fn me() -> Value {
    json!({"name": "sealedoff", "title": "SealedOff", "version": env!("CARGO_PKG_VERSION")})
}

/// Returns a JSON-RPC result message for request `id`.
///
/// `new` adds the fields that version 2026-07-28 requires. `lasts` also tells the assistant that it
/// may keep the result for an hour; it counts only together with `new`.
fn result(id: &Value, new: bool, lasts: bool, r: Value) -> Value {
    let mut r = match r {
        Value::Object(o) => o,
        _ => Map::new(),
    };
    if new {
        r.insert("resultType".into(), json!("complete"));
        r.insert(
            "_meta".into(),
            json!({"io.modelcontextprotocol/serverInfo": me()}),
        );
        if lasts {
            r.insert("ttlMs".into(), json!(3_600_000));
            r.insert("cacheScope".into(), json!("public"));
        }
    }
    json!({"jsonrpc": "2.0", "id": id, "result": r})
}

/// Reads messages from standard input until it closes, and answers them on standard output.
///
/// Calls that were already queued when the input closed are still answered, up to the first that
/// needs the app.
pub fn serve() {
    let now = Arc::new(Mutex::new(Now::default()));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    // The reading thread. It never waits for the user, so it can act on a cancellation at once.
    let reader = now.clone();
    std::thread::spawn(move || {
        let mut from = std::io::stdin().lock();
        loop {
            let mut line = Vec::new();
            match (&mut from).take(MOST_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if line.last() != Some(&b'\n') && line.len() as u64 >= MOST_LINE {
                break; // No request is this long, and nobody can tell where the next one begins.
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&line) else {
                send(&failed(&Value::Null, -32700, "Parse error", None));
                continue;
            };
            // A cancellation never enters the queue: the call it names may be the one being worked
            // on.
            if v.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
                if let Some(id) = v.pointer("/params/requestId") {
                    let mut n = held(&reader);
                    if n.call.as_ref() == Some(id) {
                        // Closing the connection makes the app take its question off the screen.
                        n.let_go();
                    }
                    // The limit keeps an assistant from filling the memory with ids that never
                    // come.
                    if n.cancelled.len() < 1000 {
                        n.cancelled.insert(id.to_string());
                    }
                }
                continue;
            }
            if tx.send(v).is_err() {
                return;
            }
        }
        // The input has ended, so the assistant is gone. The question it may still wait for is
        // taken down.
        let mut n = held(&reader);
        n.ended = true;
        n.let_go();
    });
    // The working thread: one message after another, all with the same session.
    let mut session = Session::default();
    for v in rx {
        if held(&now).ended && needs_connection(&v) {
            break;
        }
        if let Some(out) = one(&v, &mut session, &now) {
            send(&out);
        }
    }
}

/// Returns whether answering `v` may need a connection to the app. Everything else is still
/// answered after the input has ended: a program that writes all its messages at once and closes
/// its end is still reading.
fn needs_connection(v: &Value) -> bool {
    let free = ["guide", "status", "explain"];
    v.get("method").and_then(Value::as_str) == Some("tools/call")
        && v.pointer("/params/name")
            .and_then(Value::as_str)
            .is_none_or(|n| !free.contains(&n))
}

/// Answers the message `v`, or returns `None` if it gets no answer: a notification, or a call that
/// was cancelled.
fn one(v: &Value, session: &mut Session, now: &Arc<Mutex<Now>>) -> Option<Value> {
    let method = v.get("method").and_then(Value::as_str);
    // Only a request has an id.
    let Some(id) = v.get("id").filter(|i| i.is_string() || i.is_number()) else {
        // A message without an id is a notification, or the answer to a request, and this program
        // sends none. Only a message that is neither is an error.
        return (method.is_none() && v.get("result").is_none() && v.get("error").is_none())
            .then(|| failed(&Value::Null, -32600, "Invalid Request", None));
    };
    let Some(method) = method else {
        return Some(failed(id, -32600, "Invalid Request", None));
    };
    let none = json!({});
    let params = v.get("params").unwrap_or(&none);
    // The newer version names itself in every message. A version not known here is refused.
    let asked = params
        .get("_meta")
        .and_then(|m| m.get(VERSION_KEY))
        .and_then(Value::as_str);
    let new = asked == Some(NEW);
    if let Some(other) = asked.filter(|a| *a != NEW && !OLD.contains(a)) {
        let known: Vec<&str> = std::iter::once(NEW).chain(OLD).collect();
        return Some(failed(
            id,
            -32022,
            "Unsupported protocol version",
            Some(json!({"supported": known, "requested": other})),
        ));
    }
    Some(match method {
        "initialize" => {
            let want = params.get("protocolVersion").and_then(Value::as_str);
            let version = OLD.into_iter().find(|o| Some(*o) == want).unwrap_or(OLD[0]);
            result(
                id,
                false,
                false,
                json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": me(), "instructions": INSTRUCTIONS}),
            )
        }
        "server/discover" => {
            let known: Vec<&str> = std::iter::once(NEW).chain(OLD).collect();
            result(
                id,
                true,
                true,
                json!({"supportedVersions": known, "capabilities": {"tools": {}}, "instructions": INSTRUCTIONS}),
            )
        }
        "ping" => result(id, new, false, json!({})),
        "tools/list" => result(id, new, true, json!({"tools": tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let with = params.get("arguments").unwrap_or(&none);
            let out = if let Some(v) = no_connection(name, with, session) {
                v
            // A call that needs the app. Note it first, so that it can be cancelled from now on.
            } else if let Some(verb) = Verb::parse(name) {
                let token = params.pointer("/_meta/progressToken").cloned();
                {
                    let mut n = held(now);
                    if n.cancelled.remove(&id.to_string()) {
                        return None;
                    }
                    n.call = Some(id.clone());
                }
                // While the user is being asked, tell the assistant every few seconds that the call
                // goes on.
                let mut so_far = 0u32;
                let mut meanwhile = || {
                    so_far += 1;
                    if let Some(t) = &token {
                        send(
                            &json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": t, "progress": so_far, "message": "Waiting for the person at the Mac"}}),
                        );
                    }
                };
                let out = answer(
                    verb,
                    with,
                    session,
                    &mut |h| held(now).holds(h),
                    &mut meanwhile,
                );
                // The call is over. If it was cancelled meanwhile, the protocol wants no answer.
                let mut n = held(now);
                (n.call, n.hand) = (None, None);
                if n.cancelled.remove(&id.to_string()) {
                    return None;
                }
                out
            } else {
                return Some(failed(
                    id,
                    -32602,
                    &format!(
                        "Unknown tool: {}",
                        name.chars().take(64).collect::<String>()
                    ),
                    None,
                ));
            };
            // The guide is sent as plain text, everything else as JSON.
            let bad = out.get("ok") == Some(&Value::Bool(false));
            let text = match out.get("guide").and_then(Value::as_str) {
                Some(g) => g.to_string(),
                None => out.to_string(),
            };
            result(
                id,
                new,
                false,
                json!({"content": [{"type": "text", "text": text}], "structuredContent": out, "isError": bad}),
            )
        }
        _ => failed(id, -32601, "Method not found", None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers one message in a new session, and expects an answer.
    fn ask(v: Value) -> Value {
        one(&v, &mut Session::default(), &Default::default()).unwrap()
    }

    /// Every version of the protocol gets its own opening and its own form of answer. An unknown
    /// version or method is refused, and a notification gets no answer.
    #[test]
    fn both_revisions_are_answered() {
        let old = ask(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        );
        assert_eq!(old["result"]["protocolVersion"], "2025-06-18");
        let far = ask(
            json!({"id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01"}}),
        );
        assert_eq!(far["result"]["protocolVersion"], OLD[0]);
        let meta = json!({VERSION_KEY: NEW});
        let new = ask(json!({"id": "d", "method": "server/discover", "params": {"_meta": meta}}));
        assert_eq!(new["result"]["resultType"], "complete");
        assert_eq!(new["result"]["supportedVersions"][0], NEW);
        let list = ask(json!({"id": 2, "method": "tools/list", "params": {"_meta": meta}}));
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 7);
        assert!(list["result"]["ttlMs"].is_number());
        let bad = ask(
            json!({"id": 3, "method": "tools/list", "params": {"_meta": {VERSION_KEY: "2027-01-01"}}}),
        );
        assert_eq!(bad["error"]["code"], -32022);
        assert_eq!(
            ask(json!({"id": 4, "method": "nothing"}))["error"]["code"],
            -32601
        );
        assert!(one(
            &json!({"method": "notifications/initialized"}),
            &mut Session::default(),
            &Default::default()
        )
        .is_none());
    }

    /// A connection that is made just as the assistant leaves, or for a call that was cancelled, is
    /// ended at once.
    #[test]
    fn nothing_is_held_for_who_went() {
        // Hands a new connection to `n`, and returns whether it was ended.
        let gone = |n: &mut Now| {
            let (a, mut b) = UnixStream::pair().unwrap();
            b.set_nonblocking(true).unwrap();
            n.holds(Some(a));
            matches!(b.read(&mut [0; 1]), Ok(0))
        };
        assert!(!gone(&mut Now::default()));
        assert!(gone(&mut Now {
            ended: true,
            ..Default::default()
        }));
        let mut n = Now {
            call: Some(json!(7)),
            ..Default::default()
        };
        assert!(!gone(&mut n));
        n.cancelled.insert("7".into());
        assert!(gone(&mut n));
    }

    /// Only a call that needs the app is dropped once the input has ended.
    #[test]
    fn only_what_needs_no_connection_outlives_the_input() {
        let call = |n: &str| json!({"id": 1, "method": "tools/call", "params": {"name": n}});
        for n in ["show", "plan", "do", "ask", "nothing"] {
            assert!(needs_connection(&call(n)), "{n}");
        }
        for n in ["guide", "status", "explain"] {
            assert!(!needs_connection(&call(n)), "{n}");
        }
        assert!(!needs_connection(&json!({"id": 1, "method": "tools/list"})));
    }

    /// An explanation of a code, and a mistake in a list, are answered without a connection to the
    /// app.
    #[test]
    fn what_needs_no_connection_asks_for_none() {
        let v = ask(
            json!({"id": 1, "method": "tools/call", "params": {"name": "explain", "arguments": {"code": "as-501"}}}),
        );
        assert_eq!(v["result"]["isError"], false);
        assert_eq!(v["result"]["structuredContent"]["code"], "AS-501");
        // A mistake in the list is found by the table, before any connection is made.
        let v = ask(
            json!({"id": 1, "method": "tools/call", "params": {"name": "ask", "arguments": {"changes": [{"change": "set-space"}]}}}),
        );
        assert_eq!(v["result"]["isError"], true);
        assert_eq!(
            v["result"]["structuredContent"]["refused"][0]["field"],
            "space"
        );
    }
}
