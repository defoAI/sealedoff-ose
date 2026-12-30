// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a command that the app sent, by its name.
//!
//! How it works:
//! 1. The attribute `#[command]` (`crates/command`) gives each command a [`Command`]: its name, and a
//!    `call` that takes the arguments from JSON.
//! 2. [`Commands`] is the table of those that may be called. What is not in it does not exist for the
//!    app.
//! 3. The answer is JSON, or bytes for a picture. A refusal is one string, which the page puts into
//!    words.
//!
//! Where it fits:
//! - The table is filled in `engine/mod.rs`. `door.rs` calls it for every request of the app.

use crate::shell::Handle;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;

/// The arguments of a command, by their names.
pub type Args = Map<String, Value>;

/// What a command answers.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Json(Value),
    /// A picture or another file, which would be several times as long in JSON.
    Bytes(Vec<u8>),
}

/// Bytes that a command returns instead of JSON.
pub struct Bytes(pub Vec<u8>);

/// A command that is running. It ends with an answer, or with a refusal for the page to put into
/// words.
pub type Answering = Pin<Box<dyn Future<Output = Result<Reply, String>> + Send>>;

/// A function that the app can call. `#[command]` implements it.
pub trait Command {
    /// The name the app calls it by.
    const NAME: &'static str;
    /// Starts it with the arguments `args`.
    fn call(host: Handle, args: Args) -> Answering;
}

/// Takes the argument `name` out of `args`. One that is missing counts as null, which is `None` for
/// an optional argument and a refusal for any other.
pub fn arg<T: DeserializeOwned>(args: &mut Args, name: &str) -> Result<T, String> {
    let v = args.remove(name).unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| format!("the argument {name}: {e}"))
}

/// Returns the answer of a command that can't be refused.
pub fn plain(v: impl Serialize) -> Result<Reply, String> {
    serde_json::to_value(v)
        .map(Reply::Json)
        .map_err(|e| e.to_string())
}

/// Returns the answer of a command that may be refused.
pub fn result(v: Result<impl Serialize, impl Display>) -> Result<Reply, String> {
    v.map_err(|e| e.to_string()).and_then(plain)
}

/// Returns the answer of a command that returns bytes.
pub fn bytes(v: Result<Bytes, impl Display>) -> Result<Reply, String> {
    v.map(|b| Reply::Bytes(b.0)).map_err(|e| e.to_string())
}

/// Runs a command that is no `async fn`, on the main thread, and waits for its answer. Such a command
/// is short, and may use what the Mac allows on that thread only.
pub async fn on_main(
    host: Handle,
    f: impl FnOnce() -> Result<Reply, String> + Send + 'static,
) -> Result<Reply, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    host.run_on_main_thread(move || {
        // Nobody waits any more if the app has gone.
        let _ = tx.send(f());
    });
    rx.await.map_err(|e| e.to_string())?
}

/// The commands that the app may call, by their names.
#[derive(Default, Clone)]
pub struct Commands(HashMap<&'static str, fn(Handle, Args) -> Answering>);

impl Commands {
    /// Adds the command `C`.
    pub fn with<C: Command>(mut self) -> Self {
        let twice = self.0.insert(C::NAME, C::call);
        assert!(twice.is_none(), "two commands are called {}", C::NAME);
        self
    }

    /// Returns whether there is a command `name`.
    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Starts the command `name`. Returns `None` if there is none with that name.
    pub fn call(&self, host: Handle, name: &str, args: Args) -> Option<Answering> {
        self.0.get(name).map(|f| f(host, args))
    }

    /// Returns the names of all commands, in the order of the alphabet.
    pub fn names(&self) -> Vec<&'static str> {
        let mut all: Vec<_> = self.0.keys().copied().collect();
        all.sort_unstable();
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An argument is read by its name, and only an optional one may be missing.
    #[test]
    fn an_argument_that_is_missing_is_none_or_a_refusal() {
        let mut args = json!({"id": "a", "on": true}).as_object().unwrap().clone();
        assert_eq!(arg::<String>(&mut args, "id").unwrap(), "a");
        assert_eq!(arg::<Option<String>>(&mut args, "name").unwrap(), None);
        assert!(arg::<String>(&mut args, "id").is_err(), "it is taken out");
        assert!(arg::<String>(&mut args, "on").is_err(), "of another kind");
    }

    #[test]
    fn an_answer_is_json_or_bytes_and_a_refusal_is_its_words() {
        assert_eq!(plain(()).unwrap(), Reply::Json(Value::Null));
        assert_eq!(result(Ok::<_, String>(3)).unwrap(), Reply::Json(json!(3)));
        assert_eq!(result(Err::<(), _>("no")).unwrap_err(), "no");
        let b = bytes(Ok::<_, String>(Bytes(vec![1, 2]))).unwrap();
        assert_eq!(b, Reply::Bytes(vec![1, 2]));
    }
}
